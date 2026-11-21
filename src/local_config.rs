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
    /// The files are already restored; only Apache's restart is left.
    #[serde(default)]
    restart_pending: bool,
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
        Err(e) => format!("{error}; {e}"),
    })
}

/// The files are back but Apache isn't: the change is closed, the service is
/// the operator's to start.
fn restored_but_not_restarted(e: MigrateError) -> MigrateError {
    MigrateError::GateBlocked(format!(
        "the previous configuration and management state were restored, but Apache didn't restart ({e}). \
         Start Apache (XAMPP Control Panel or services.msc) once the cause is fixed"
    ))
}

fn still_pending(e: MigrateError) -> MigrateError {
    MigrateError::GateBlocked(format!(
        "recovery remains pending: {e}. Retry the action to restore the saved configuration before making other changes"
    ))
}

/// Before a change: the current config must already pass `httpd -t` and
/// Apache must be running. Every change verifies itself by restarting and
/// serving, and its rollback needs the same, so a broken baseline, a
/// stopped service (it would be started) or an unknown state refuses with
/// nothing changed.
fn check_baseline(control: &dyn ApacheControl) -> Result<()> {
    control.config_test().map_err(|e| {
        MigrateError::GateBlocked(format!(
            "Apache's current configuration already fails its check ({e}); fix that first. Nothing was changed"
        ))
    })?;
    match control.running() {
        Ok(true) => Ok(()),
        Ok(false) => Err(MigrateError::GateBlocked(format!(
            "{} isn't running. Start it first: the change is checked by restarting Apache and serving it, and \
             this tool won't start a server you stopped. Nothing was changed",
            control.describe()
        ))),
        Err(e) => Err(MigrateError::GateBlocked(format!(
            "can't tell whether {} is running ({e}). Nothing was changed",
            control.describe()
        ))),
    }
}

/// Puts the saved files back (Apache and state first, hosts last, every
/// file attempted), records that only the restart is left, restarts Apache,
/// then closes the recovery record. A file that can't be restored keeps the
/// record; a restart that fails after the files are back is reported on its
/// own (the operator starts Apache) and closes it. A process that dies
/// before either leaves the restart recorded for the next launch's recovery.
/// `owner`: the record is this transaction's (not an enclosing one's).
fn restore_and_close(
    backup: &ProductionBackup,
    root: &Path,
    work: &Path,
    hosts: &Path,
    control: &dyn ApacheControl,
    owner: bool,
) -> Result<()> {
    // An HTTPS removal sets the certificate folder aside before its check.
    crate::local_https::put_certificates_back(root).map_err(still_pending)?;
    backup
        .restore_configuration(hosts, root, work)
        .map_err(still_pending)?;
    if owner {
        mark_restart_pending(work).map_err(still_pending)?;
    }
    let restarted = (|| {
        control.config_test()?;
        control.stop()?;
        control.start()
    })();
    restarted_then_close(work, restarted, owner)
}

/// Recovery of a change whose files were restored but whose restart may not
/// have happened: Apache is stopped if it runs, then started.
fn restart_and_close(work: &Path, control: &dyn ApacheControl) -> Result<()> {
    let restarted = (|| {
        control.config_test()?;
        if control.running()? {
            control.stop()?;
        }
        control.start()
    })();
    restarted_then_close(work, restarted, true)
}

fn restarted_then_close(work: &Path, restarted: Result<()>, owner: bool) -> Result<()> {
    let closed = if owner { close(work) } else { Ok(()) };
    match (restarted, closed) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(e)) => Err(still_pending(e)),
        (Err(e), Ok(())) => Err(restored_but_not_restarted(e)),
        (Err(e), Err(c)) => Err(MigrateError::GateBlocked(format!(
            "{}; the recovery record couldn't be closed ({c}), so retrying restarts Apache again",
            restored_but_not_restarted(e)
        ))),
    }
}

fn mark_restart_pending(work: &Path) -> Result<()> {
    let mut intent: Intent = serde_json::from_slice(&std::fs::read(work.join(PENDING))?)?;
    intent.restart_pending = true;
    crate::safety_io::atomic_write(&work.join(PENDING), &serde_json::to_vec_pretty(&intent)?)?;
    Ok(())
}

/// The change is over: its record and snapshots go.
fn close(work: &Path) -> Result<()> {
    std::fs::remove_file(work.join(PENDING))?;
    prune_snapshots_logged(work);
    Ok(())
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
    pub fn begin(
        root: &Path,
        work: &Path,
        hosts: &Path,
        control: &dyn ApacheControl,
    ) -> Result<Self> {
        Self::begin_scoped(root, work, hosts, true, control)
    }

    /// HTTPS does not edit hosts. In particular its test-instance recovery
    /// must not acquire write responsibility for the system hosts file.
    pub fn begin_without_hosts(
        root: &Path,
        work: &Path,
        hosts: &Path,
        control: &dyn ApacheControl,
    ) -> Result<Self> {
        Self::begin_scoped(root, work, hosts, false, control)
    }

    fn begin_scoped(
        root: &Path,
        work: &Path,
        hosts: &Path,
        include_hosts: bool,
        control: &dyn ApacheControl,
    ) -> Result<Self> {
        let key = crate::safety_io::normalized(work)?;
        let nested = ACTIVE.with(|a| a.borrow().contains(&key));
        if !nested {
            ensure_no_pending(work)?;
            check_baseline(control)?;
            // Leftovers from older releases or a failed cleanup.
            prune_snapshots_logged(work);
        }
        let mut paths = paths(root, work, hosts);
        if !include_hosts {
            paths.retain(|path| path != hosts);
        }
        let refs: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
        let backup = ProductionBackup::take(work, "local-config", &refs)?;
        if !nested {
            let intent = Intent {
                schema_version: 1,
                root: crate::safety_io::normalized(root)?,
                snapshot: backup.directory().to_owned(),
                restart_pending: false,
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
            close(&self.work)?;
        }
        Ok(())
    }

    pub fn rollback(&self, control: &dyn ApacheControl) -> Result<()> {
        restore_and_close(
            &self.backup,
            &self.root,
            &self.work,
            &self.hosts,
            control,
            self.owner,
        )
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
    if intent.schema_version == 1 && intent.root != crate::safety_io::normalized(root)? {
        return Err(MigrateError::GateBlocked(format!(
            "this work folder holds an unfinished configuration change for the XAMPP install at {}, not {}; \
             nothing was changed. Select {} and open the HTTPS or domains screen to restore it",
            intent.root.display(),
            root.display(),
            intent.root.display()
        )));
    }
    if intent.schema_version != 1
        || snapshot.parent()
            != Some(crate::safety_io::normalized(&work.join("production-snapshots"))?.as_path())
    {
        return Err(MigrateError::GateBlocked(
            "the configuration recovery record has an unsupported version or an unsafe snapshot path; nothing was changed"
                .into(),
        ));
    }
    if intent.restart_pending {
        restart_and_close(work, control)?;
        return Ok(true);
    }
    let backup = ProductionBackup::load(&snapshot, &paths(root, work, hosts))?;
    restore_and_close(&backup, root, work, hosts, control, true)?;
    Ok(true)
}

/// Snapshots hold copies of Apache's configs and the HTTPS private key, so
/// none outlives the change it protects (HTTPS #14). Every snapshot no open
/// recovery record refers to is deleted, and the deletion checked. With a
/// record that can't be read, nothing is deleted.
pub(crate) fn prune_snapshots(work: &Path) -> Result<()> {
    let keep = match std::fs::read(work.join(PENDING)) {
        Ok(bytes) => match serde_json::from_slice::<Intent>(&bytes) {
            Ok(intent) => Some(crate::safety_io::normalized(&intent.snapshot)?),
            Err(_) => return Ok(()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let dir = work.join("production-snapshots");
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let mut left = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if !path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("local-config-"))
        {
            continue;
        }
        if keep
            .as_ref()
            .is_some_and(|k| crate::safety_io::normalized(&path).is_ok_and(|p| &p == k))
        {
            continue;
        }
        let _ = std::fs::remove_dir_all(&path);
        if path.exists() {
            left.push(path.display().to_string());
        }
    }
    if left.is_empty() {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(format!(
            "couldn't delete configuration snapshots that hold a copy of the HTTPS private key: {}; delete them by hand",
            left.join(", ")
        )))
    }
}

/// The change itself is done; a snapshot that couldn't be deleted is
/// logged and deleted again at the next change.
fn prune_snapshots_logged(work: &Path) {
    if let Err(e) = prune_snapshots(work) {
        crate::diagnostics::record("snapshot_cleanup_failed", "local_config", &e.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Default)]
    struct Apache {
        starts: Cell<usize>,
        fail: Cell<bool>,
        stopped: Cell<bool>,
        broken_config: Cell<bool>,
        /// The process dies once Apache is stopped, before it starts again.
        die_before_start: Cell<bool>,
    }
    impl ApacheControl for Apache {
        fn running(&self) -> Result<bool> {
            Ok(!self.stopped.get())
        }
        fn config_test(&self) -> Result<()> {
            if self.broken_config.get() {
                return Err(MigrateError::Other("injected config error".into()));
            }
            Ok(())
        }
        fn stop(&self) -> Result<()> {
            self.stopped.set(true);
            Ok(())
        }
        fn start(&self) -> Result<()> {
            if self.die_before_start.get() {
                panic!("simulated process death between stop and start");
            }
            if self.fail.get() {
                return Err(MigrateError::Other("injected restart failure".into()));
            }
            self.starts.set(self.starts.get() + 1);
            self.stopped.set(false);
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
    fn pruning_local_config_preserves_extension_repair_copies() {
        let f = Fixture::new();
        let saved = f
            .work
            .join("production-snapshots/php-extensions-pending/php.ini");
        std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
        std::fs::write(&saved, "original configuration").unwrap();
        std::fs::create_dir_all(f.work.join("production-snapshots/local-config-old")).unwrap();
        prune_snapshots(&f.work).unwrap();
        assert_eq!(
            std::fs::read_to_string(saved).unwrap(),
            "original configuration"
        );
        assert!(!f
            .work
            .join("production-snapshots/local-config-old")
            .exists());
    }

    #[test]
    fn snapshots_with_the_private_key_dont_outlive_their_change() {
        let f = Fixture::new();
        let snapshots = || {
            std::fs::read_dir(f.work.join("production-snapshots"))
                .map(|d| d.count())
                .unwrap_or(0)
        };
        let transaction =
            Transaction::begin(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap();
        assert_eq!(snapshots(), 1);
        // An open change keeps its snapshot; an unrelated leftover goes.
        std::fs::create_dir_all(f.work.join("production-snapshots/local-config-old")).unwrap();
        prune_snapshots(&f.work).unwrap();
        assert_eq!(snapshots(), 1);
        assert!(transaction.backup.directory().is_dir());
        transaction.commit().unwrap();
        assert_eq!(snapshots(), 0, "committed: no copy of the key remains");
        drop(transaction);
        // A rolled-back change, and one restored by recovery, leave none either.
        let transaction =
            Transaction::begin(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap();
        transaction.rollback(&Apache::default()).unwrap();
        assert_eq!(snapshots(), 0);
        drop(transaction);
        drop(Transaction::begin(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap());
        assert!(restore_pending(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap());
        assert_eq!(snapshots(), 0);
    }

    #[test]
    fn failed_metadata_commit_and_failed_restore_leave_recoverable_state() {
        let f = Fixture::new();
        let transaction =
            Transaction::begin(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap();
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
    fn a_broken_baseline_or_a_stopped_apache_refuses_before_any_change() {
        let f = Fixture::new();
        let broken = Apache::default();
        broken.broken_config.set(true);
        let refused = Transaction::begin(&f.root, &f.work, &f.hosts, &broken)
            .err()
            .unwrap()
            .to_string();
        assert!(
            refused.contains("already fails its check") && refused.contains("Nothing was changed"),
            "{refused}"
        );
        let stopped = Apache::default();
        stopped.stopped.set(true);
        let refused = Transaction::begin(&f.root, &f.work, &f.hosts, &stopped)
            .err()
            .unwrap()
            .to_string();
        assert!(refused.contains("isn't running"), "{refused}");
        assert!(!pending(&f.work), "no recovery record was written");
        assert_eq!(stopped.starts.get(), 0, "a stopped Apache is never started");
    }

    #[test]
    fn a_read_only_hosts_file_never_stops_the_apache_files_being_restored() {
        let f = Fixture::new();
        let apache = Apache::default();
        let transaction = Transaction::begin(&f.root, &f.work, &f.hosts, &apache).unwrap();
        std::fs::write(f.root.join("apache/conf/httpd.conf"), "new Apache").unwrap();
        let changed = crate::local_sites::hosts::with_owned_domains(
            "127.0.0.1 localhost\n",
            &f.root,
            &["new.test".into()],
            &[],
        )
        .unwrap();
        std::fs::write(&f.hosts, &changed).unwrap();
        let mut permissions = std::fs::metadata(&f.hosts).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&f.hosts, permissions.clone()).unwrap();
        assert!(
            transaction.rollback(&apache).is_err(),
            "hosts couldn't be restored"
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("apache/conf/httpd.conf")).unwrap(),
            "old Apache"
        );
        assert!(pending(&f.work), "hosts still needs restoring");
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&f.hosts, permissions).unwrap();
        drop(transaction);
        assert!(
            recover(&f.root, &f.work, &f.hosts, &apache).is_err(),
            "restored; retry the action"
        );
        assert!(!std::fs::read_to_string(&f.hosts)
            .unwrap()
            .contains("new.test"));
        assert!(!pending(&f.work));
    }

    #[test]
    fn a_failed_restart_after_restoring_closes_the_change_and_says_apache_is_down() {
        let f = Fixture::new();
        let transaction =
            Transaction::begin(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap();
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
        let error = transaction.rollback(&apache).unwrap_err().to_string();
        assert!(
            error.contains("were restored, but Apache didn't restart"),
            "{error}"
        );
        assert!(
            !pending(&f.work),
            "the files are back; nothing is left to recover"
        );
        assert!(!std::fs::read_to_string(&f.hosts)
            .unwrap()
            .contains("new.test"));
    }

    #[test]
    fn a_process_dying_between_rollback_stop_and_start_leaves_the_restart_recorded() {
        let f = Fixture::new();
        let dying = Apache::default();
        let transaction = Transaction::begin(&f.root, &f.work, &f.hosts, &dying).unwrap();
        std::fs::write(f.root.join("apache/conf/httpd.conf"), "new Apache").unwrap();
        dying.die_before_start.set(true);
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = transaction.rollback(&dying);
        }));
        assert!(died.is_err());
        drop(transaction);
        assert!(dying.stopped.get(), "Apache was left stopped");
        assert!(pending(&f.work), "the restart is still owed");
        assert_eq!(
            std::fs::read_to_string(f.root.join("apache/conf/httpd.conf")).unwrap(),
            "old Apache"
        );
        // The next launch: files already restored, so only Apache restarts,
        // whether or not it is running by then.
        let apache = Apache::default();
        apache.stopped.set(true);
        std::fs::write(f.root.join("apache/conf/httpd.conf"), "edited since").unwrap();
        assert!(restore_pending(&f.root, &f.work, &f.hosts, &apache).unwrap());
        assert_eq!(apache.starts.get(), 1);
        assert!(!apache.stopped.get());
        assert!(!pending(&f.work));
        assert_eq!(
            std::fs::read_to_string(f.root.join("apache/conf/httpd.conf")).unwrap(),
            "edited since",
            "restored files aren't restored again"
        );
    }

    #[test]
    fn a_process_dying_during_launch_recovery_restart_is_recovered_again() {
        let f = Fixture::new();
        drop(Transaction::begin(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap());
        std::fs::write(f.root.join("apache/conf/httpd.conf"), "new Apache").unwrap();
        let dying = Apache::default();
        dying.die_before_start.set(true);
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = restore_pending(&f.root, &f.work, &f.hosts, &dying);
        }));
        assert!(died.is_err());
        assert!(pending(&f.work));
        // A handled failure hands the restart to the operator and closes it.
        let failing = Apache {
            fail: Cell::new(true),
            ..Apache::default()
        };
        let error = recover(&f.root, &f.work, &f.hosts, &failing)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Apache didn't restart"), "{error}");
        assert!(!pending(&f.work));
        assert_eq!(
            std::fs::read_to_string(f.root.join("apache/conf/httpd.conf")).unwrap(),
            "old Apache"
        );
    }

    #[test]
    fn recovery_preserves_another_installs_hosts_entries() {
        let f = Fixture::new();
        let transaction =
            Transaction::begin(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap();
        let changed = crate::local_sites::hosts::with_owned_domains(
            "127.0.0.1 localhost\n",
            &f.root,
            &["new.test".into()],
            &[],
        )
        .unwrap();
        std::fs::write(&f.hosts, &changed).unwrap();
        drop(transaction); // Interrupted.
        let changed = crate::local_sites::hosts::with_owned_domains(
            &std::fs::read_to_string(&f.hosts).unwrap(),
            &f.base.join("other-install"),
            &["other.test".into()],
            &[],
        )
        .unwrap();
        std::fs::write(&f.hosts, changed).unwrap();
        assert!(recover(&f.root, &f.work, &f.hosts, &Apache::default())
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
        let outer = Transaction::begin(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap();
        let inner = Transaction::begin(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap();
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
        let transaction =
            Transaction::begin(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap();
        let snapshot = transaction.backup.directory().to_owned();
        drop(transaction);
        std::fs::write(f.root.join("apache/conf/httpd.conf"), "new Apache").unwrap();
        std::fs::create_dir_all(f.base.join("other")).unwrap();
        let other = restore_pending(&f.base.join("other"), &f.work, &f.hosts, &Apache::default())
            .unwrap_err()
            .to_string();
        let recorded = crate::safety_io::normalized(&f.root).unwrap();
        assert!(
            other.contains(&recorded.display().to_string()),
            "names the recorded install: {other}"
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
        let transaction =
            Transaction::begin_without_hosts(&f.root, &f.work, &f.hosts, &Apache::default())
                .unwrap();
        std::fs::write(f.root.join("apache/conf/httpd.conf"), "new Apache").unwrap();
        drop(transaction);
        assert!(restore_pending(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap());
        assert_eq!(
            std::fs::read_to_string(f.root.join("apache/conf/httpd.conf")).unwrap(),
            "old Apache"
        );
        assert!(f.hosts.is_dir());
    }
}
