use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
struct Fixture {
    base: PathBuf,
    root: PathBuf,
    work: PathBuf,
    marker: prepare::PreparedMarker,
}
impl Fixture {
    fn new() -> Self {
        let base =
            std::env::temp_dir().join(format!("xampp-pma-switch-{:016x}", rand::random::<u64>()));
        let root = base.join("install");
        let work = base.join("work");
        let prepared = work.join("prepared");
        for p in [
            root.join("phpMyAdmin"),
            root.join("apache"),
            root.join("php"),
            root.join("mysql"),
            root.join("htdocs"),
            prepared.clone(),
        ] {
            std::fs::create_dir_all(p).unwrap();
        }
        for (dir, v) in [
            (root.join("phpMyAdmin"), "5.2.1"),
            (prepared.clone(), "5.2.3"),
        ] {
            std::fs::write(dir.join("package.json"), format!(r#"{{"version":"{v}"}}"#)).unwrap();
            std::fs::write(dir.join("index.php"), v).unwrap();
            std::fs::write(dir.join("config.inc.php"), "<?php // preserved secret").unwrap();
        }
        let marker = prepare::PreparedMarker {
            schema_version: 1,
            xampp_root: root.clone(),
            prepared_dir: prepared.clone(),
            from_version: "5.2.1".into(),
            target_version: "5.2.3".into(),
            archive_sha256: "a".repeat(64),
            source_files: prepare::persistent_inventory(&root.join("phpMyAdmin")).unwrap(),
            prepared_files: FileInventory::capture(&prepared).unwrap(),
            ready_to_switch: false,
            website_php: "8.2.12".into(),
            unsupported_php_confirmed: false,
            validation_eligible: true,
        };
        Self {
            base,
            root,
            work,
            marker,
        }
    }
    fn execute(&self, fail_new: bool, auto: bool) -> SwitchReport {
        execute(
            &self.root,
            &self.work,
            &self.marker,
            auto,
            &Mock {
                fail_new,
                calls: AtomicUsize::new(0),
            },
        )
        .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}
struct Mock {
    fail_new: bool,
    calls: AtomicUsize,
}
impl Monitor for Mock {
    fn capture(&self, root: &Path, _: &Path, version: &str) -> Result<Health> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_new && version == "5.2.3" {
            return Err(blocked("forced fixture failure"));
        }
        assert_eq!(inventory::installed_version(root).as_deref(), Some(version));
        Ok(Health { http: vec![] })
    }
}

#[test]
fn damaged_health_configuration_refuses_before_creating_a_switch_journal_or_moving_live_files() {
    let f = Fixture::new();
    let path = crate::health::health_probes_path(&f.work);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{\"probes\":[").unwrap();
    let before = FileInventory::capture(&f.root).unwrap();
    let error = execute(
        &f.root,
        &f.work,
        &f.marker,
        true,
        &RealMonitor {
            password: None,
            runtime: None,
        },
    )
    .err()
    .expect("damaged checks must block the switch")
    .to_string();
    assert!(error.contains("isn't valid"), "{error}");
    before.verify(&f.root).unwrap();
    assert!(load_journal(&f.work).unwrap().is_none());
}

#[test]
fn damaged_health_configuration_during_the_post_swap_capture_triggers_recovery() {
    struct DamageAfterSwap(AtomicUsize);
    impl Monitor for DamageAfterSwap {
        fn capture(&self, root: &Path, work: &Path, version: &str) -> Result<Health> {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                return Ok(Health { http: vec![] });
            }
            let path = crate::health::health_probes_path(work);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "{\"probes\":[").unwrap();
            RealMonitor {
                password: None,
                runtime: None,
            }
            .capture(root, work, version)
        }
    }
    let f = Fixture::new();
    let report = execute(
        &f.root,
        &f.work,
        &f.marker,
        true,
        &DamageAfterSwap(AtomicUsize::new(0)),
    )
    .unwrap();
    assert_eq!(report.outcome, "rolled_back");
    assert!(report.reason.as_deref().unwrap().contains("isn't valid"));
    assert_eq!(
        inventory::installed_version(&f.root).as_deref(),
        Some("5.2.1")
    );
    assert!(report.failed_dir.is_some_and(|p| p.exists()));
    assert_eq!(
        load_journal(&f.work).unwrap().unwrap().step,
        Step::RolledBack
    );
}

#[test]
fn switch_keeps_config_and_previous_copy_rollback_preserves_new_copy_and_finalize_deletes_only_owned_backup(
) {
    let f = Fixture::new();
    let report = f.execute(false, true);
    assert_eq!(report.outcome, "switched");
    assert!(report.previous_dir.exists());
    assert_eq!(
        inventory::installed_version(&f.root).as_deref(),
        Some("5.2.3")
    );
    assert_eq!(
        std::fs::read(f.root.join("phpMyAdmin/config.inc.php")).unwrap(),
        std::fs::read(report.previous_dir.join("config.inc.php")).unwrap()
    );
    let mut journal = load_journal(&f.work).unwrap().unwrap();
    restore(&mut journal, &f.work).unwrap();
    assert_eq!(
        inventory::installed_version(&f.root).as_deref(),
        Some("5.2.1")
    );
    assert!(journal.failed_dir().exists());
    let result = finalize(&f.root, &f.work, &f.root.to_string_lossy(), true, true).unwrap();
    assert_eq!(result.deleted, [journal.failed_dir()]);
    assert!(!journal_path(&f.work).exists());
    assert!(f.root.join("phpMyAdmin").exists());
}
#[test]
fn finalize_never_deletes_a_retained_copy_whose_tmp_holds_the_operators_files() {
    let f = Fixture::new();
    let report = f.execute(false, true);
    assert_eq!(report.outcome, "switched");
    let previous = report.previous_dir.clone();
    std::fs::create_dir_all(previous.join("tmp/twig/ab")).unwrap();
    std::fs::write(previous.join("tmp/twig/ab/cache.php"), "cache").unwrap();
    std::fs::create_dir_all(previous.join("tmp/save")).unwrap();
    std::fs::write(previous.join("tmp/save/shop-export.sql"), "user export").unwrap();
    let refused = finalize(&f.root, &f.work, &f.root.to_string_lossy(), true, true)
        .err()
        .unwrap()
        .to_string();
    assert!(
        refused.contains("shop-export.sql") && refused.contains("nothing was deleted"),
        "{refused}"
    );
    assert!(previous.join("tmp/save/shop-export.sql").is_file());
    assert!(journal_path(&f.work).exists(), "the update stays open");
    // Finalizing without deleting is still possible, and so is deleting once
    // the file has been moved.
    std::fs::remove_dir_all(previous.join("tmp/save")).unwrap();
    let result = finalize(&f.root, &f.work, &f.root.to_string_lossy(), true, true).unwrap();
    assert_eq!(result.deleted, [previous]);
}
#[test]
fn failed_health_automatically_restores_old_files_or_leaves_recoverable_journal_when_disabled() {
    for auto in [true, false] {
        let f = Fixture::new();
        let result = f.execute(true, auto);
        assert_eq!(
            result.outcome,
            if auto {
                "rolled_back"
            } else {
                "needs_recovery"
            }
        );
        assert_eq!(
            inventory::installed_version(&f.root).as_deref(),
            Some(if auto { "5.2.1" } else { "5.2.3" })
        );
        let mut journal = load_journal(&f.work).unwrap().unwrap();
        restore(&mut journal, &f.work).unwrap();
        assert_eq!(journal.step, Step::RolledBack);
    }
}
#[test]
fn recovery_reconciles_a_crash_after_each_rename_before_its_journal_write() {
    for crash in [0, 1, 2, 3] {
        let f = Fixture::new();
        let result = f.execute(false, true);
        let mut j = result.journal;
        // Return to the pre-switch disk shape, then simulate interrupted steps.
        std::fs::rename(f.root.join("phpMyAdmin"), j.incoming_dir()).unwrap();
        std::fs::rename(j.previous_dir(), f.root.join("phpMyAdmin")).unwrap();
        j.step = Step::OldMovePending;
        j.save(&f.work).unwrap();
        if crash >= 1 {
            std::fs::rename(f.root.join("phpMyAdmin"), j.previous_dir()).unwrap();
        }
        if crash >= 2 {
            std::fs::rename(j.incoming_dir(), f.root.join("phpMyAdmin")).unwrap();
        }
        if crash >= 3 {
            std::fs::rename(f.root.join("phpMyAdmin"), j.failed_dir()).unwrap();
            std::fs::rename(j.previous_dir(), f.root.join("phpMyAdmin")).unwrap();
        }
        restore(&mut j, &f.work).unwrap();
        assert_eq!(j.step, Step::RolledBack);
        assert_eq!(
            inventory::installed_version(&f.root).as_deref(),
            Some("5.2.1")
        );
        assert!(!j.incoming_dir().exists());
    }
}
#[test]
fn an_edit_to_the_never_moved_live_folder_closes_recovery_instead_of_wedging_it() {
    let f = Fixture::new();
    let mut j = f.execute(false, true).journal;
    // Back to the moment the new copy was ready and the live one not moved.
    std::fs::rename(f.root.join("phpMyAdmin"), j.incoming_dir()).unwrap();
    std::fs::rename(j.previous_dir(), f.root.join("phpMyAdmin")).unwrap();
    j.step = Step::IncomingReady;
    j.save(&f.work).unwrap();
    std::fs::write(
        f.root.join("phpMyAdmin/themes-note.txt"),
        "edited meanwhile",
    )
    .unwrap();
    restore(&mut j, &f.work).unwrap();
    assert_eq!(j.step, Step::RolledBack);
    assert!(
        j.message
            .as_deref()
            .is_some_and(|m| m.contains("never replaced")),
        "{:?}",
        j.message
    );
    assert_eq!(
        std::fs::read_to_string(f.root.join("phpMyAdmin/themes-note.txt")).unwrap(),
        "edited meanwhile"
    );
    assert!(
        !j.incoming_dir().exists(),
        "the prepared copy is cleaned up"
    );
    // A live folder that is the new version still needs a person.
    let f = Fixture::new();
    let mut j = f.execute(false, true).journal;
    std::fs::remove_dir_all(j.previous_dir()).unwrap();
    assert!(restore(&mut j, &f.work).is_err());
}
#[test]
fn drift_corrupt_journals_wrong_root_and_unsafe_identifiers_fail_closed() {
    let f = Fixture::new();
    std::fs::write(f.marker.prepared_dir.join("index.php"), "tampered").unwrap();
    assert!(execute(
        &f.root,
        &f.work,
        &f.marker,
        true,
        &Mock {
            fail_new: false,
            calls: AtomicUsize::new(0)
        }
    )
    .is_err());
    assert!(!journal_path(&f.work).exists());
    std::fs::write(journal_path(&f.work), "broken").unwrap();
    assert!(load_journal(&f.work).is_err());
    let f = Fixture::new();
    let mut j = f.execute(false, true).journal;
    assert!(j.validate(&f.base).is_err());
    j.operation_id = "../escape".into();
    assert!(j.validate(&f.root).is_err());
    assert!(authorize(&f.root, "wrong", true).is_err());
    assert!(authorize(&f.root, &f.root.to_string_lossy(), false).is_err());
}

#[test]
fn cancelled_copy_and_incoming_corruption_never_rename_the_live_tree() {
    let f = Fixture::new();
    let control = crate::jobs::JobControl::default();
    control.cancel_flag().store(true, Ordering::SeqCst);
    let result = crate::jobs::with_job(control, || {
        execute(
            &f.root,
            &f.work,
            &f.marker,
            true,
            &Mock {
                fail_new: false,
                calls: AtomicUsize::new(0),
            },
        )
    });
    assert!(result.is_err());
    assert_eq!(
        inventory::installed_version(&f.root).as_deref(),
        Some("5.2.1")
    );
    assert!(!journal_path(&f.work).exists());
    struct CorruptIncoming;
    impl Monitor for CorruptIncoming {
        fn capture(&self, _: &Path, _: &Path, _: &str) -> Result<Health> {
            Ok(Health { http: vec![] })
        }
        fn before_rename(&self, _: &Path) -> Result<()> {
            Err(blocked("forced runtime drift"))
        }
    }
    let report = execute(&f.root, &f.work, &f.marker, true, &CorruptIncoming).unwrap();
    assert_eq!(report.outcome, "rolled_back");
    assert_eq!(
        inventory::installed_version(&f.root).as_deref(),
        Some("5.2.1")
    );
    assert!(!report.journal.incoming_dir().exists());
}

#[test]
fn unknown_or_insufficient_install_space_refuses_before_any_copy() {
    struct Space(Option<u64>);
    impl Monitor for Space {
        fn capture(&self, _: &Path, _: &Path, _: &str) -> Result<Health> {
            Ok(Health { http: vec![] })
        }
        fn free_space(&self, _: &Path) -> Option<u64> {
            self.0
        }
    }
    let f = Fixture::new();
    let incoming = crate::disk::checked_dir_size(&f.marker.prepared_dir).unwrap();
    for free in [None, Some(incoming + INCOMING_SPACE_MARGIN - 1)] {
        let error = execute(&f.root, &f.work, &f.marker, true, &Space(free))
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("free disk space"), "{error}");
        assert!(!journal_path(&f.work).exists());
        let leftovers: Vec<_> = std::fs::read_dir(&f.root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("phpMyAdmin-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert_eq!(
            inventory::installed_version(&f.root).as_deref(),
            Some("5.2.1")
        );
    }
    let report = execute(
        &f.root,
        &f.work,
        &f.marker,
        true,
        &Space(Some(incoming + INCOMING_SPACE_MARGIN)),
    )
    .unwrap();
    assert_eq!(report.outcome, "switched");
}

#[test]
fn a_never_promoted_incoming_copy_is_removed_even_when_the_journal_cannot_be_written() {
    /// The copy filled the drive: every later journal write fails.
    struct FullDrive<'a>(&'a Path);
    impl Monitor for FullDrive<'_> {
        fn capture(&self, _: &Path, _: &Path, _: &str) -> Result<Health> {
            Ok(Health { http: vec![] })
        }
        fn before_rename(&self, _: &Path) -> Result<()> {
            let journal = journal_path(self.0);
            std::fs::remove_file(&journal).unwrap();
            std::fs::create_dir(&journal).unwrap();
            Err(blocked("forced failure after the copy"))
        }
    }
    let f = Fixture::new();
    let report = execute(&f.root, &f.work, &f.marker, true, &FullDrive(&f.work)).unwrap();
    assert_eq!(report.outcome, "needs_recovery");
    assert!(!report.journal.incoming_dir().exists());
    assert_eq!(
        inventory::installed_version(&f.root).as_deref(),
        Some("5.2.1")
    );
    // Once the journal can be written again, Recover closes the record.
    std::fs::remove_dir(journal_path(&f.work)).unwrap();
    let mut journal = report.journal;
    journal.step = Step::IncomingReady;
    journal.save(&f.work).unwrap();
    restore(&mut journal, &f.work).unwrap();
    assert!(journal.step == Step::RolledBack);
}

#[cfg(windows)]
#[test]
fn a_real_windows_open_file_blocks_the_rename_until_retry_then_the_switch_succeeds() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = Fixture::new();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(f.root.join("phpMyAdmin/index.php"))
        .unwrap();
    let outside = f.root.join("unexpected-rename");
    assert!(std::fs::rename(f.root.join("phpMyAdmin"), &outside).is_err());
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(350));
        drop(file);
    });
    let result = f.execute(false, true);
    release.join().unwrap();
    assert_eq!(result.outcome, "switched");
    assert_eq!(
        inventory::installed_version(&f.root).as_deref(),
        Some("5.2.3")
    );
}

#[test]
fn an_unverifiable_endpoint_is_named_before_any_change() {
    let message =
        unsupported_endpoint(&MigrateError::Other("login form not found".into())).to_string();
    assert!(
        message.contains("login form not found") && message.contains("Nothing was changed"),
        "{message}"
    );
    assert!(
        message.contains("only on HTTPS") && message.contains("PmaAbsoluteUri"),
        "{message}"
    );
}
#[test]
fn a_failed_restore_keeps_its_cause_and_the_elevation_hint() {
    let denied = restore_failed_reason(
        "login failed",
        &MigrateError::Other("Access is denied. (os error 5)".into()),
    );
    assert!(
        denied.contains("login failed")
            && denied.contains("os error 5")
            && denied.contains("as administrator")
            && denied.contains("Recover"),
        "{denied}"
    );
    let other = restore_failed_reason(
        "login failed",
        &MigrateError::GateBlocked("ambiguous live/failed phpMyAdmin folders".into()),
    );
    assert!(
        other.contains("ambiguous") && !other.contains("administrator"),
        "{other}"
    );
}
#[test]
fn the_cookie_login_password_is_tried_before_any_change() {
    let refused = cookie_login_ready(None, false, |_| panic!("no login without a password"))
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("empty password") && refused.contains("nothing was changed"),
        "{refused}"
    );
    let refused = cookie_login_ready(Some(""), false, |_| panic!("an empty field is no password"))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("empty password"), "{refused}");
    let wrong = cookie_login_ready(Some("typo"), false, |_| {
        Err(MigrateError::Other(
            "Access denied for user 'root'@'localhost'".into(),
        ))
    })
    .unwrap_err()
    .to_string();
    assert!(
        wrong.contains("didn't accept root") && wrong.contains("Access denied"),
        "{wrong}"
    );
    let tried = std::cell::Cell::new(None);
    cookie_login_ready(Some("right"), false, |p| {
        tried.set(p.map(str::to_owned));
        Ok(())
    })
    .unwrap();
    assert_eq!(tried.take().as_deref(), Some("right"));
    cookie_login_ready(None, true, |p| {
        assert!(p.is_none());
        Ok(())
    })
    .unwrap();
}
