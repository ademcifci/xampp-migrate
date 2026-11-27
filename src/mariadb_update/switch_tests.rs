use super::*;
use std::cell::RefCell;

// Runs only in a subprocess explicitly selected by the dump tests below.
// SQL and errors are synthetic; no database or service is contacted.
#[test]
fn recovery_dump_child_fixture() {
    let Ok(mode) = std::env::var("XAMPP_TOOLBOX_ROLLBACK_DUMP_TEST") else {
        return;
    };
    std::io::stdout()
        .write_all(b"-- synthetic dump\nINSERT INTO t VALUES ('keep me');\n")
        .unwrap();
    std::io::stdout().flush().unwrap();
    match mode.as_str() {
        "complete" => println!("-- Dump completed on 2026-11-21"),
        "failure" => std::process::exit(23),
        "timeout" => std::thread::sleep(Duration::from_secs(30)),
        "truncated" => {}
        _ => panic!("unknown synthetic dump mode"),
    }
}

fn recovery_dump_child(mode: &str) -> std::process::Command {
    let mut command = crate::platform::command(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "mariadb_update::switch::tests::recovery_dump_child_fixture",
            "--nocapture",
        ])
        .env("XAMPP_TOOLBOX_ROLLBACK_DUMP_TEST", mode);
    command
}

#[test]
fn recovery_dump_streams_complete_output_and_cleans_failed_or_timed_out_attempts() {
    let f = Fixture::new();
    let destination = f.work.join("dump.sql");
    for mode in ["failure", "truncated", "timeout"] {
        std::fs::write(&destination, "previous complete dump").unwrap();
        let timeout = if mode == "timeout" {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(10)
        };
        let started = std::time::Instant::now();
        let error = dump_command(&mut recovery_dump_child(mode), &destination, timeout)
            .unwrap_err()
            .to_string();
        if mode == "timeout" {
            assert!(error.contains("timed out"), "{error}");
            assert!(started.elapsed() < Duration::from_secs(10));
        }
        assert_eq!(
            std::fs::read_to_string(&destination).unwrap(),
            "previous complete dump"
        );
        assert!(std::fs::read_dir(&f.work).unwrap().all(|e| !e
            .unwrap()
            .path()
            .extension()
            .is_some_and(|x| x == "partial")));
    }
    dump_command(
        &mut recovery_dump_child("complete"),
        &destination,
        Duration::from_secs(10),
    )
    .unwrap();
    assert!(std::fs::read_to_string(&destination)
        .unwrap()
        .contains("-- Dump completed"));
    assert!(std::fs::read_to_string(&destination)
        .unwrap()
        .contains("keep me"));
}

#[test]
fn recovery_dump_writer_failure_stops_the_child_and_cancellation_cleans_up() {
    let f = Fixture::new();
    let destination = f.work.join("dump.sql");
    std::fs::write(&destination, "completed dump").unwrap();
    let output = crate::recovery_output::Output::new(&destination)
        .unwrap()
        .limited_to(0);
    let partial = output.partial().to_owned();
    let started = std::time::Instant::now();
    let error = dump_command_into(
        &mut recovery_dump_child("timeout"),
        output,
        Duration::from_secs(10),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("budget"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!partial.exists());
    let control = crate::jobs::JobControl::default();
    control
        .cancel_flag()
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let error = crate::jobs::with_job(control, || {
        dump_command(
            &mut recovery_dump_child("timeout"),
            &destination,
            Duration::from_secs(10),
        )
    })
    .unwrap_err();
    assert!(matches!(error, MigrateError::Cancelled));
    assert_eq!(
        std::fs::read_to_string(destination).unwrap(),
        "completed dump"
    );
    assert!(std::fs::read_dir(&f.work).unwrap().all(|e| !e
        .unwrap()
        .path()
        .extension()
        .is_some_and(|x| x == "partial")));
}

#[cfg(windows)]
#[test]
fn failed_compatibility_dump_publication_preserves_both_completed_dumps() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = Fixture::new();
    let input = f.work.join("user.sql");
    let destination = f.work.join("old.sql");
    let original = "CREATE TABLE t (a TEXT) COLLATE utf8mb4_uca1400_ai_ci;\n";
    std::fs::write(&input, original).unwrap();
    std::fs::write(&destination, "previous complete compatibility dump").unwrap();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&destination)
        .unwrap();
    assert!(write_dump_for_old_version(&input, &destination).is_err());
    drop(held);
    assert_eq!(std::fs::read_to_string(&input).unwrap(), original);
    assert_eq!(
        std::fs::read_to_string(destination).unwrap(),
        "previous complete compatibility dump"
    );
    assert!(std::fs::read_dir(&f.work).unwrap().all(|e| !e
        .unwrap()
        .path()
        .extension()
        .is_some_and(|x| x == "partial")));
}

// The fixture binaries contain text; the production entry point reads mysqld's
// version, while these tests exercise the same locked finalization with the
// fixture's version provider.
fn finalize(root: Option<&Path>, work: &Path, delete: bool) -> Result<FinalizeReport> {
    let typed = root.map(|r| r.to_string_lossy().into_owned());
    let delete = delete.then_some((typed.as_deref(), true));
    finalize_with_version(root, work, delete, true, &|root| {
        std::fs::read_to_string(root.join("mysql/VERSION")).ok()
    })
}

/// Records what rollback asks of the server.
#[derive(Default)]
struct FakeDb {
    calls: RefCell<Vec<&'static str>>,
}

#[test]
fn rollback_locks_cover_controller_resolution_and_observe_finalization() {
    for delete in [false, true] {
        let f = Fixture::new();
        f.mysql_folder("mysql", "10.11.19", "new");
        f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "old");
        for dir in ["apache", "php", "htdocs"] {
            std::fs::create_dir_all(f.root.join(dir)).unwrap();
        }
        f.journal(SwitchStep::Switched).save(&f.work).unwrap();
        with_rollback_journal(&f.root, &f.work, |_| {
            let root = f.root.clone();
            let work = f.work.clone();
            // This models another process finalizing while db_control resolves.
            // It must not acquire the locks, even though no service action ran yet.
            let error = std::thread::spawn(move || finalize(Some(&root), &work, delete))
                .join()
                .unwrap()
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("owns this folder"),
                "unexpected concurrent finalization error: {error}"
            );
            Ok(())
        })
        .unwrap();
        finalize(Some(&f.root), &f.work, delete).unwrap();
        let called = std::cell::Cell::new(false);
        assert!(with_rollback_journal(&f.root, &f.work, |_| {
            called.set(true);
            Ok(())
        })
        .is_err());
        assert!(!called.get(), "a finalized journal reached service control");
        assert_eq!(f.data(), "new");
        assert!(!journal_path(&f.work).exists());
    }
}

impl DbControl for FakeDb {
    fn start(&self) -> Result<()> {
        self.calls.borrow_mut().push("start");
        Ok(())
    }
    fn stop(&self) -> Result<()> {
        self.calls.borrow_mut().push("stop");
        Ok(())
    }
    fn is_running(&self) -> bool {
        false
    }
    fn describe(&self) -> String {
        "fake".into()
    }
}

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    work: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

impl Fixture {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!(
            "xampp-mariadb-switch-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("instance");
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        Self { base, root, work }
    }

    /// A MariaDB folder whose version is recorded in `VERSION` for the fake check.
    fn mysql_folder(&self, name: &str, version: &str, data: &str) {
        let dir = self.root.join(name);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("bin").join("mysqld.exe"), "").unwrap();
        std::fs::write(dir.join("VERSION"), version).unwrap();
        std::fs::write(dir.join("data").join("marker"), data).unwrap();
    }

    fn journal(&self, step: SwitchStep) -> SwitchJournal {
        SwitchJournal {
            xampp_root: self.root.clone(),
            test_instance: true,
            from_version: "10.4.32".into(),
            to_version: "10.11.19".into(),
            previous_dir: self.root.join("mysql-previous-10.4.32"),
            incoming_dir: self.root.join("mysql-incoming-10.11.19"),
            failed_dir: None,
            backup_dir: None,
            step,
            message: None,
            started_at: Utc::now(),
            switched_at: None,
            updated_at: Utc::now(),
            new_server_ran: Some(false),
            baseline_table_count: None,
        }
    }

    fn rollback(&self, journal: &mut SwitchJournal, db: &dyn DbControl) -> Result<()> {
        rollback_with(journal, &self.work, db, &|mysql| {
            std::fs::read_to_string(mysql.join("VERSION")).ok()
        })
    }

    fn data(&self) -> String {
        std::fs::read_to_string(self.root.join("mysql").join("data").join("marker")).unwrap()
    }
}

#[test]
fn a_requested_dump_that_cannot_be_made_refuses_the_rollback() {
    use SwitchStep::*;
    // The new server may have taken writes and isn't running: refuse. That
    // includes a first start whose outcome was never recorded (NewInPlace).
    for step in [NewInPlace, DbStarted, Upgraded, Switched] {
        let refused = plan_dump(true, step, true, false).unwrap_err().to_string();
        assert!(
            refused.contains("Nothing was rolled back"),
            "{step:?}: {refused}"
        );
    }
    // Running new server: dump, including when it started but the journal
    // write recording that didn't happen.
    for step in [NewInPlace, DbStarted, Upgraded, Switched] {
        for may_have_run in [false, true] {
            assert_eq!(
                plan_dump(true, step, may_have_run, true).unwrap(),
                DumpPlan::Dump,
                "{step:?}"
            );
        }
    }
    // Nothing of the new server's to keep, and the report says why.
    for (step, may_have_run, running) in [
        (Started, true, true),
        (DbStopped, true, false),
        (DataCopied, true, true),
        (OldMovedAside, true, false),
        (NewInPlace, false, false),
    ] {
        assert!(
            matches!(
                plan_dump(true, step, may_have_run, running).unwrap(),
                DumpPlan::Skip(_)
            ),
            "{step:?}"
        );
    }
    // Not asked for: never refused, and still explained.
    match plan_dump(false, Switched, true, false).unwrap() {
        DumpPlan::Skip(reason) => assert!(
            reason.contains("mysql-failed-") && reason.contains("recovery copy"),
            "{reason}"
        ),
        DumpPlan::Dump => panic!("dumped without being asked"),
    }
}

/// Starts "successfully", but the process dies right after: the journal on
/// disk at that moment is all that survives, and no later save succeeds.
struct CrashAfterStart {
    work: PathBuf,
    on_disk: RefCell<Option<SwitchJournal>>,
}

impl DbControl for CrashAfterStart {
    fn start(&self) -> Result<()> {
        *self.on_disk.borrow_mut() = load_journal(&self.work).unwrap();
        // A directory at the journal path deterministically prevents saving.
        std::fs::remove_file(journal_path(&self.work)).unwrap();
        std::fs::create_dir_all(journal_path(&self.work)).unwrap();
        Ok(())
    }
    fn stop(&self) -> Result<()> {
        Ok(())
    }
    fn is_running(&self) -> bool {
        false
    }
    fn describe(&self) -> String {
        "fake".into()
    }
}

#[test]
fn a_first_start_that_was_never_recorded_still_counts_as_having_run() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.11.19", "new writes");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    for dir in ["apache", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(dir)).unwrap();
    }
    let mut journal = f.journal(SwitchStep::NewInPlace);
    journal.switched_at = Some(Utc::now());
    journal.save(&f.work).unwrap();
    let db = CrashAfterStart {
        work: f.work.clone(),
        on_disk: RefCell::new(None),
    };
    assert!(first_start(&mut journal, &f.work, &db).is_err());
    let mut reloaded = db.on_disk.take().expect("journal on disk at the start");
    std::fs::remove_dir(journal_path(&f.work)).unwrap();
    reloaded.save(&f.work).unwrap();
    assert_eq!(reloaded.step, SwitchStep::NewInPlace);
    assert_ne!(reloaded.new_server_ran, Some(false));

    // Stopped since (a shutdown, say): a requested dump refuses instead of
    // calling the new data untouched.
    assert!(rollback_dump_plan(true, &reloaded, false)
        .unwrap_err()
        .to_string()
        .contains("Nothing was rolled back"));

    // Rolled back without the dump: deleting the failed copy still needs
    // the explicit discard.
    f.rollback(&mut reloaded, &FakeDb::default()).unwrap();
    assert_eq!(f.data(), "original");
    assert!(reloaded.failed_copy_may_hold_newer_writes());
    let typed = f.root.to_string_lossy().into_owned();
    let delete = Some((Some(typed.as_str()), true));
    let version = |root: &Path| std::fs::read_to_string(root.join("mysql/VERSION")).ok();
    let refused = finalize_with_version(Some(&f.root), &f.work, delete, false, &version)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("may hold writes"), "{refused}");
    let failed = reloaded.failed_dir.clone().unwrap();
    assert_eq!(
        std::fs::read_to_string(failed.join("data/marker")).unwrap(),
        "new writes"
    );
}

#[test]
fn the_dump_for_the_old_version_leaves_out_every_system_database() {
    let listed =
        "information_schema\nmysql\nMySQL\nperformance_schema\nsys\nphpmyadmin\nshop\nwp_site\n\n";
    assert_eq!(
        old_version_databases(listed),
        ["phpmyadmin", "shop", "wp_site"]
    );
    assert!(old_version_databases("mysql\nsys\n").is_empty());
}

#[test]
fn carried_mariadb_source_changes_and_missing_hashes_require_preparation_again() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.root.join("mysql/certs")).unwrap();
    let source = f.root.join("mysql/certs/client.key");
    std::fs::write(&source, "old key").unwrap();
    let mut marker = PreparedMarker {
        rehearsal_safety_version: prepare::REHEARSAL_SAFETY_VERSION,
        version: "10.11.19".into(),
        from_version: "10.4.32".into(),
        install_root: f.root.clone(),
        prepared_dir: f.work.join("prepared"),
        source_my_ini_sha256: String::new(),
        inventory_file: f.work.join("inventory"),
        ini_changes: vec![],
        carried_over: vec!["certs/".into()],
        carried_source_hashes: Some(
            [(
                PathBuf::from("certs/client.key"),
                crate::hash::sha256_file(&source).unwrap(),
            )]
            .into_iter()
            .collect(),
        ),
        rehearsal: Default::default(),
        estimated_downtime_seconds: 0,
        ready: true,
        findings: vec![],
        prepared_at: Utc::now(),
    };
    verify_carried_source(&marker, &f.root).unwrap();
    std::fs::write(&source, "new key").unwrap();
    assert!(verify_carried_source(&marker, &f.root)
        .unwrap_err()
        .to_string()
        .contains("prepare again"));
    std::fs::remove_file(&source).unwrap();
    assert!(verify_carried_source(&marker, &f.root).is_err());
    marker.carried_source_hashes = None;
    assert!(verify_carried_source(&marker, &f.root)
        .unwrap_err()
        .to_string()
        .contains("no carried-file hashes"));
}

#[test]
fn public_recovery_keeps_missing_mysql_visible_and_reaches_authorization() {
    let f = Fixture::new();
    for name in ["apache", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(name)).unwrap();
    }
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    f.journal(SwitchStep::OldMovedAside).save(&f.work).unwrap();
    let state = status(None, &f.work);
    assert_eq!(state.xampp_root, f.root);
    assert!(state.journal.is_some());
    let error = rollback(None, &f.work, &f.root.to_string_lossy(), false, false, None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("authorization"), "{error}");
    assert!(f.root.join("mysql-previous-10.4.32/data/marker").is_file());
}

#[test]
fn legacy_crash_after_swap_requires_review_before_deleting_newer_writes() {
    let f = Fixture::new();
    for name in ["apache", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(name)).unwrap();
    }
    f.mysql_folder("mysql", "10.11.19", "writes after reboot");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    let mut journal = f.journal(SwitchStep::NewInPlace);
    assert_eq!(journal.new_server_ran, Some(false));
    f.rollback(&mut journal, &FakeDb::default()).unwrap();
    assert!(journal.failed_copy_may_hold_newer_writes());
    let failed = journal.failed_dir.unwrap();
    let typed = f.root.to_string_lossy();
    let error = finalize_with_version(
        Some(&f.root),
        &f.work,
        Some((Some(&typed), true)),
        false,
        &|root| std::fs::read_to_string(root.join("mysql/VERSION")).ok(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("discard") || error.contains("newer writes"),
        "{error}"
    );
    assert!(failed.join("data/marker").is_file());
}

#[test]
fn interrupted_between_the_renames_puts_the_old_folder_back() {
    let f = Fixture::new();
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    f.mysql_folder("mysql-incoming-10.11.19", "10.11.19", "copy");
    let mut journal = f.journal(SwitchStep::OldMovedAside);
    let db = FakeDb::default();
    f.rollback(&mut journal, &db).unwrap();
    assert_eq!(f.data(), "original");
    assert!(!journal.previous_dir.exists() && !journal.incoming_dir.exists());
    assert!(journal.failed_dir.is_none());
    assert_eq!(journal.step, SwitchStep::RolledBack);
    assert_eq!(*db.calls.borrow(), ["stop", "start"]);
    assert_eq!(
        load_journal(&f.work).unwrap().unwrap().step,
        SwitchStep::RolledBack,
        "journaled"
    );
}

#[test]
fn after_the_swap_the_new_folder_is_kept_as_failed_and_the_original_data_returns() {
    let f = Fixture::new();
    // The second rename finished but the crash came before its journal write.
    f.mysql_folder("mysql", "10.11.19", "upgraded");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    let mut journal = f.journal(SwitchStep::OldMovedAside);
    f.rollback(&mut journal, &FakeDb::default()).unwrap();
    assert_eq!(
        f.data(),
        "original",
        "the old server never sees upgraded data"
    );
    let failed = journal.failed_dir.clone().unwrap();
    assert!(failed
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("mysql-failed-10.11.19-"));
    assert_eq!(
        std::fs::read_to_string(failed.join("data").join("marker")).unwrap(),
        "upgraded",
        "kept, not deleted"
    );
}

#[test]
fn before_the_swap_only_the_incoming_copy_is_removed() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.4.32", "original");
    f.mysql_folder("mysql-incoming-10.11.19", "10.11.19", "partial copy");
    let mut journal = f.journal(SwitchStep::DbStopped);
    let db = FakeDb::default();
    f.rollback(&mut journal, &db).unwrap();
    assert_eq!(f.data(), "original");
    assert!(!journal.incoming_dir.exists());
    assert!(journal.failed_dir.is_none());
    assert_eq!(*db.calls.borrow(), ["stop", "start"]);
}

#[test]
fn rollback_journal_write_failure_cannot_remove_the_live_mysql_folder() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.11.19", "new writes");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    let mut journal = f.journal(SwitchStep::Switched);
    // A directory at the journal path deterministically prevents saving.
    std::fs::create_dir_all(f.work.join(JOURNAL_FILE)).unwrap();
    let db = FakeDb::default();
    assert!(f.rollback(&mut journal, &db).is_err());
    assert_eq!(f.data(), "new writes");
    assert!(journal.previous_dir.join("data/marker").is_file());
    assert!(!journal.failed_dir.as_ref().unwrap().exists());
}

#[test]
fn rollback_after_displacing_the_new_server_does_not_require_starting_it_for_a_dump() {
    let f = Fixture::new();
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    f.mysql_folder("mysql-failed-10.11.19", "10.11.19", "new writes");
    let mut journal = f.journal(SwitchStep::Switched);
    journal.failed_dir = Some(f.root.join("mysql-failed-10.11.19"));
    assert!(matches!(
        rollback_dump_plan(true, &journal, false).unwrap(),
        DumpPlan::Skip(_)
    ));
    f.rollback(&mut journal, &FakeDb::default()).unwrap();
    assert_eq!(f.data(), "original");
    assert_eq!(
        std::fs::read_to_string(journal.failed_dir.unwrap().join("data/marker")).unwrap(),
        "new writes"
    );
}

#[test]
fn rollback_refuses_to_start_anything_it_cannot_verify() {
    let f = Fixture::new();
    let mut journal = f.journal(SwitchStep::NewInPlace);
    let db = FakeDb::default();
    assert!(f
        .rollback(&mut journal, &db)
        .unwrap_err()
        .to_string()
        .contains("Put the previous MariaDB back by hand"));
    assert!(db.calls.borrow().is_empty(), "nothing stopped or started");

    // A healthy new server with no retained copy keeps running.
    f.mysql_folder("mysql", "10.11.19", "upgraded");
    let db = FakeDb::default();
    let mut journal = f.journal(SwitchStep::Switched);
    journal.previous_dir = f.root.join("mysql-previous-missing");
    assert!(f
        .rollback(&mut journal, &db)
        .unwrap_err()
        .to_string()
        .contains("not 10.4.32"));
    assert!(db.calls.borrow().is_empty(), "the live server was stopped");
    assert_eq!(f.data(), "upgraded");
}

#[test]
fn an_unreadable_version_before_the_stop_is_not_reported_as_a_mismatch() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.11.19", "upgraded");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    let mut journal = f.journal(SwitchStep::Switched);
    let db = FakeDb::default();
    let error = rollback_with(&mut journal, &f.work, &db, &|_| None)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("couldn't be read") && error.contains("nothing was stopped"),
        "{error}"
    );
    assert!(!error.contains("reports MariaDB"), "{error}");
    assert!(db.calls.borrow().is_empty(), "the server was stopped");
    assert_eq!(f.data(), "upgraded");
}

#[test]
fn an_unreadable_version_after_the_renames_can_be_retried_to_completion() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.11.19", "new writes");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    let mut journal = f.journal(SwitchStep::Switched);
    let reads = std::cell::Cell::new(0);
    let db = FakeDb::default();
    // The retained copy reads fine before the stop; the folder back in place
    // then times out (antivirus scanning it).
    let error = rollback_with(&mut journal, &f.work, &db, &|mysql| {
        reads.set(reads.get() + 1);
        if reads.get() == 1 {
            std::fs::read_to_string(mysql.join("VERSION")).ok()
        } else {
            None
        }
    })
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("is back in") && error.contains("Run the rollback again"),
        "{error}"
    );
    assert!(!error.contains("start it once"), "{error}");
    assert!(
        !db.calls.borrow().contains(&"start"),
        "an unverified server was started"
    );
    assert_ne!(journal.step, SwitchStep::RolledBack);
    assert_eq!(f.data(), "original");

    // Run again with a readable version: it checks, starts and finishes.
    f.rollback(&mut journal, &db).unwrap();
    assert_eq!(journal.step, SwitchStep::RolledBack);
    assert!(db.calls.borrow().contains(&"start"));
}

#[test]
fn a_damaged_retained_copy_leaves_the_live_server_running_and_in_place() {
    // As after a finalize delete that stopped part-way.
    for damage in ["bin/mysqld.exe", "data", "VERSION"] {
        let f = Fixture::new();
        f.mysql_folder("mysql", "10.11.19", "upgraded");
        f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
        let damaged = f.root.join("mysql-previous-10.4.32").join(damage);
        if damaged.is_dir() {
            std::fs::remove_dir_all(&damaged).unwrap()
        } else {
            std::fs::remove_file(&damaged).unwrap()
        }
        let db = FakeDb::default();
        let mut journal = f.journal(SwitchStep::Switched);
        assert!(f.rollback(&mut journal, &db).is_err(), "{damage}");
        assert!(
            db.calls.borrow().is_empty(),
            "{damage}: the live server was stopped"
        );
        assert_eq!(f.data(), "upgraded", "{damage}: the live folder was moved");
        assert!(journal.failed_dir.is_none());
    }
}

#[test]
fn a_rolled_back_copy_the_new_server_ran_in_needs_an_explicit_discard_to_delete() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.4.32", "original");
    f.mysql_folder("mysql-failed-10.11.19", "10.11.19", "ran and took writes");
    for dir in ["apache", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(dir)).unwrap();
    }
    let mut journal = f.journal(SwitchStep::RolledBack);
    journal.failed_dir = Some(f.root.join("mysql-failed-10.11.19"));
    journal.switched_at = Some(Utc::now());
    journal.new_server_ran = Some(true);
    journal.save(&f.work).unwrap();
    let typed = f.root.to_string_lossy().into_owned();
    let delete = Some((Some(typed.as_str()), true));
    let version = |root: &Path| std::fs::read_to_string(root.join("mysql/VERSION")).ok();
    let refused = finalize_with_version(Some(&f.root), &f.work, delete, false, &version)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("may hold writes") && refused.contains("nothing was deleted"),
        "{refused}"
    );
    assert!(f.root.join("mysql-failed-10.11.19").is_dir() && journal_path(&f.work).exists());
    // Keeping it is always possible.
    let kept = finalize_with_version(Some(&f.root), &f.work, None, false, &version).unwrap();
    assert_eq!(kept.kept, [f.root.join("mysql-failed-10.11.19")]);
    // An older journal (unknown) counts as possible; one where the new server
    // never started doesn't.
    journal.new_server_ran = None;
    journal.save(&f.work).unwrap();
    assert!(finalize_with_version(Some(&f.root), &f.work, delete, false, &version).is_err());
    journal.new_server_ran = Some(false);
    journal.save(&f.work).unwrap();
    assert_eq!(
        finalize_with_version(Some(&f.root), &f.work, delete, false, &version)
            .unwrap()
            .deleted,
        [f.root.join("mysql-failed-10.11.19")]
    );
}

#[test]
fn finalize_deletes_only_this_updates_folders_inside_the_install() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.11.19", "upgraded");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    for dir in ["apache", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(dir)).unwrap();
    }
    let mut journal = f.journal(SwitchStep::NewInPlace);
    journal.save(&f.work).unwrap();
    assert!(
        finalize(Some(&f.root), &f.work, true).is_err(),
        "an unfinished switch can't be finalized"
    );
    journal.set(&f.work, SwitchStep::Switched).unwrap();
    // Without --delete-old the previous folder (the rollback) stays.
    let report = finalize(Some(&f.root), &f.work, false).unwrap();
    assert!(report.deleted.is_empty() && journal.previous_dir.exists());
    assert!(!journal_path(&f.work).exists() && report.journal_archived_to.is_file());

    journal.save(&f.work).unwrap();
    let report = finalize(Some(&f.root), &f.work, true).unwrap();
    assert_eq!(report.deleted, [journal.previous_dir.clone()]);
    assert!(
        f.root.join("mysql").exists(),
        "the live folder is never touched"
    );

    // A previous folder outside the install, or not named by this mode, is kept.
    let outside = f.base.join("mysql-previous-10.4.32");
    std::fs::create_dir_all(&outside).unwrap();
    journal.previous_dir = outside.clone();
    journal.save(&f.work).unwrap();
    assert_eq!(
        finalize(Some(&f.root), &f.work, true).unwrap().kept,
        [outside]
    );
}

#[test]
fn the_old_version_copy_rewrites_uca1400_on_non_utf8_but_ascii_lines() {
    let f = Fixture::new();
    let full = f.work.join("full.sql");
    std::fs::write(
        &full,
        b"CREATE TABLE `t` DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_uca1400_ai_ci;\n",
    )
    .unwrap();
    let old = f.work.join("old.sql");
    write_dump_for_old_version(&full, &old).unwrap();
    let text = std::fs::read_to_string(&old).unwrap();
    assert!(text.contains("utf8mb4_unicode_520_ci"), "{text}");
}

#[test]
fn the_old_version_copy_of_a_dump_drops_the_sandbox_line_and_new_collations() {
    let f = Fixture::new();
    let full = f.work.join("full.sql");
    std::fs::write(
        &full,
        "/*M!999999\\- enable the sandbox mode */ \n-- MariaDB dump 10.20-11.8.9-MariaDB\n\
         CREATE TABLE `t` (`s` varchar(20) COLLATE utf8mb4_uca1400_ai_ci) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_uca1400_ai_ci;\n\
         CREATE TABLE `u` (`s` varchar(20)) DEFAULT CHARSET=utf8mb3 COLLATE=utf8mb3_uca1400_as_cs;\n\
         INSERT INTO `t` VALUES ('keep _uca1400_ in data? only in names');\n",
    )
    .unwrap();
    let old = f.work.join("old.sql");
    write_dump_for_old_version(&full, &old).unwrap();
    let text = std::fs::read_to_string(&old).unwrap();
    assert!(text.starts_with("-- MariaDB dump"), "{text}");
    assert!(
        !text.contains("utf8mb4_uca1400") && !text.contains("utf8mb3_uca1400"),
        "{text}"
    );
    assert!(
        text.contains("COLLATE=utf8mb4_unicode_520_ci")
            && text.contains("COLLATE=utf8mb3_unicode_520_ci")
    );
}

#[test]
fn partial_backup_manifest_is_not_reused() {
    use crate::discover::XamppInstall;
    use crate::manifest::{BackupManifest, DatabaseExportRecord};
    let expected: BTreeSet<String> = ["mysql", "wp"]
        .into_iter()
        .map(str::to_owned)
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let root = PathBuf::from(r"C:\xampp");
    let manifest = BackupManifest {
        schema_version: BackupManifest::SCHEMA_VERSION,
        created_at: Utc::now(),
        xampp_root: root.clone(),
        install_snapshot: XamppInstall {
            root: root.clone(),
            apache: None,
            mysql: None,
            php: None,
            htdocs: root.join("htdocs"),
            services: vec![],
            detected_databases: vec![],
            database_discovery_error: None,
        },
        databases: vec![DatabaseExportRecord {
            name: "wp".into(),
            sql_file: PathBuf::from("sql/database-0000.sql"),
            bytes: 1,
            sha256: String::new(),
            success: true,
            error: None,
        }],
        excluded_databases: vec![],
        file_copy: None,
        notes: vec![],
        scope: crate::manifest::BackupScope::AllDatabases,
    };
    assert!(!backup_covers_install(&manifest, &expected));
}

#[test]
fn a_non_ascii_database_name_reads_back_as_the_backup_lists_it() {
    use crate::discover::XamppInstall;
    use crate::manifest::{BackupManifest, DatabaseExportRecord};
    // The client is asked for UTF-8 (10.4 would otherwise answer in latin1).
    assert_eq!(UTF8_CLIENT, "--default-character-set=utf8mb4");
    let listed =
        prepare::decode_utf8_reply("café\nmysql\ninformation_schema\n".as_bytes().to_vec())
            .unwrap();
    let expected = user_database_names(&listed);
    assert!(expected.contains("café"), "{expected:?}");
    let root = PathBuf::from(r"C:\xampp");
    let record = |name: &str| DatabaseExportRecord {
        name: name.into(),
        sql_file: PathBuf::from("sql/database-0000.sql"),
        bytes: 1,
        sha256: String::new(),
        success: true,
        error: None,
    };
    let manifest = BackupManifest {
        schema_version: BackupManifest::SCHEMA_VERSION,
        created_at: Utc::now(),
        xampp_root: root.clone(),
        install_snapshot: XamppInstall {
            root: root.clone(),
            apache: None,
            mysql: None,
            php: None,
            htdocs: root.join("htdocs"),
            services: vec![],
            detected_databases: vec![],
            database_discovery_error: None,
        },
        databases: vec![record("café"), record("mysql")],
        excluded_databases: vec![],
        file_copy: None,
        notes: vec![],
        scope: crate::manifest::BackupScope::AllDatabases,
    };
    assert!(backup_covers_install(&manifest, &expected));

    // A latin1 reply is an error naming the problem, not `caf\u{FFFD}`.
    let latin1 = prepare::decode_utf8_reply(b"caf\xe9\n".to_vec())
        .unwrap_err()
        .to_string();
    assert!(
        latin1.contains("isn't valid UTF-8") && latin1.contains("offset 3"),
        "{latin1}"
    );
}

#[test]
fn compatibility_dump_changes_only_collation_syntax_and_preserves_raw_data() {
    let f = Fixture::new();
    let full = f.work.join("full.sql");
    let old = f.work.join("compatible.sql");
    let original = b"-- COLLATE=utf8mb4_uca1400_ai_ci\r\n\
        /* COLLATE utf8mb4_uca1400_ai_ci\n still a comment */\n\
        CREATE TABLE `utf8mb4_uca1400_ai_ci` (`value` text) COLLATE\n = UTF8MB4_UCA1400_AI_CI;\r\n\
        INSERT INTO `t` VALUES ('utf8mb4_uca1400_ai_ci'), ('COLLATE=utf8mb4_uca1400_ai_ci'),\n\
        ('a:1:{s:4:\"test\";s:21:\"utf8mb4_uca1400_ai_ci\";}'),\n\
        ('multiline\nCOLLATE=utf8mb4_uca1400_ai_ci'),\n\
        ('escaped \\' COLLATE=utf8mb4_uca1400_ai_ci'),\n\
        ('doubled '' COLLATE=utf8mb4_uca1400_ai_ci'),\n\
        ('raw \xff COLLATE=utf8mb4_uca1400_ai_ci');\n\
        ALTER TABLE `t` COLLATE utf8mb3_uca1400_as_cs;\n\
        # COLLATE=utf8mb4_uca1400_ai_ci\n\
        INSERT INTO `t` VALUES ('no final newline');";
    std::fs::write(&full, original).unwrap();
    write_dump_for_old_version(&full, &old).unwrap();
    let expected = original
        .windows(b"UTF8MB4_UCA1400_AI_CI".len())
        .position(|w| w == b"UTF8MB4_UCA1400_AI_CI")
        .unwrap();
    let mut bytes = original.to_vec();
    bytes.splice(
        expected..expected + b"UTF8MB4_UCA1400_AI_CI".len(),
        b"UTF8MB4_unicode_520_ci".iter().copied(),
    );
    let second = bytes
        .windows(b"utf8mb3_uca1400_as_cs".len())
        .position(|w| w == b"utf8mb3_uca1400_as_cs")
        .unwrap();
    bytes.splice(
        second..second + b"utf8mb3_uca1400_as_cs".len(),
        b"utf8mb3_unicode_520_ci".iter().copied(),
    );
    assert_eq!(std::fs::read(old).unwrap(), bytes);
    assert_eq!(
        std::fs::read(full).unwrap(),
        original,
        "the original recovery dump is never modified"
    );
}

#[test]
fn compatibility_dump_converts_executable_schema_comments_but_preserves_their_literals() {
    let f = Fixture::new();
    let from = f.work.join("schema.sql");
    let to = f.work.join("compatible.sql");
    let original = b"CREATE DATABASE /*!32312 IF NOT EXISTS*/ `shop` /*!40100 DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_uca1400_ai_ci */;\n\
        /*M!100100 ALTER TABLE `t` COLLATE\n utf8mb3_uca1400_as_cs */;\n\
        /*!40101 SET @literal='COLLATE utf8mb4_uca1400_ai_ci' */;\n";
    let expected = b"CREATE DATABASE /*!32312 IF NOT EXISTS*/ `shop` /*!40100 DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_520_ci */;\n\
        /*M!100100 ALTER TABLE `t` COLLATE\n utf8mb3_unicode_520_ci */;\n\
        /*!40101 SET @literal='COLLATE utf8mb4_uca1400_ai_ci' */;\n";
    std::fs::write(&from, original).unwrap();
    write_dump_for_old_version(&from, &to).unwrap();
    assert_eq!(std::fs::read(to).unwrap(), expected);
}

#[test]
fn finalization_refuses_other_installs_and_changed_live_mariadb_without_archiving() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.11.19", "upgraded");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    for dir in ["apache", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(dir)).unwrap();
    }
    let other = f.base.join("other-install");
    for dir in ["apache", "mysql", "php", "htdocs"] {
        std::fs::create_dir_all(other.join(dir)).unwrap();
    }
    let mut journal = f.journal(SwitchStep::Switched);
    journal.save(&f.work).unwrap();
    assert!(finalize(Some(&other), &f.work, true)
        .unwrap_err()
        .to_string()
        .contains("different XAMPP"));
    assert!(journal_path(&f.work).exists() && journal.previous_dir.exists());
    std::fs::write(f.root.join("mysql/VERSION"), "11.8.9").unwrap();
    assert!(finalize(Some(&f.root), &f.work, true)
        .unwrap_err()
        .to_string()
        .contains("does not match"));
    assert!(journal_path(&f.work).exists() && journal.previous_dir.exists());
}

#[test]
fn backup_reuse_checks_every_sql_file_not_just_the_manifest() {
    use crate::discover::XamppInstall;
    use crate::manifest::DatabaseExportRecord;
    let f = Fixture::new();
    std::fs::create_dir_all(&f.root).unwrap();
    let backup = f.work.join("backup");
    std::fs::create_dir_all(backup.join("sql")).unwrap();
    let sql = backup.join("sql/db.sql");
    let contents = b"CREATE DATABASE `shop`;\n";
    std::fs::write(&sql, contents).unwrap();
    let manifest = BackupManifest {
        schema_version: BackupManifest::SCHEMA_VERSION,
        created_at: Utc::now(),
        xampp_root: f.root.clone(),
        install_snapshot: XamppInstall {
            root: f.root.clone(),
            apache: None,
            mysql: None,
            php: None,
            htdocs: f.root.join("htdocs"),
            services: vec![],
            detected_databases: vec!["shop".into()],
            database_discovery_error: None,
        },
        databases: vec![DatabaseExportRecord {
            name: "shop".into(),
            sql_file: PathBuf::from("sql/db.sql"),
            bytes: contents.len() as u64,
            sha256: crate::hash::sha256_bytes(contents),
            success: true,
            error: None,
        }],
        excluded_databases: vec![],
        file_copy: None,
        notes: vec![],
        scope: crate::manifest::BackupScope::AllDatabases,
    };
    manifest.save(&backup).unwrap();
    let expected = ["shop".to_string()].into_iter().collect();
    assert!(reusable_backup(&backup, &f.root, &expected));
    for corrupt in [b"x".to_vec(), vec![b'x'; contents.len()]] {
        std::fs::write(&sql, corrupt).unwrap();
        assert!(!reusable_backup(&backup, &f.root, &expected));
    }
    std::fs::remove_file(&sql).unwrap();
    assert!(!reusable_backup(&backup, &f.root, &expected));

    // A confirmed corrupt exclusion may cover only that missing database;
    // every included SQL file must still pass the same integrity check.
    std::fs::write(&sql, contents).unwrap();
    let mut manifest = manifest;
    manifest.scope = crate::manifest::BackupScope::FullExceptConfirmedCorrupt;
    manifest.excluded_databases = vec!["broken".into()];
    manifest.save(&backup).unwrap();
    let expected = ["shop".to_string(), "broken".to_string()]
        .into_iter()
        .collect();
    assert!(!reusable_backup(&backup, &f.root, &expected));
    assert!(reusable_backup_with_exclusions(
        &backup,
        &f.root,
        &expected,
        &["broken".into()]
    ));
    std::fs::write(&sql, vec![b'x'; contents.len()]).unwrap();
    assert!(!reusable_backup_with_exclusions(
        &backup,
        &f.root,
        &expected,
        &["broken".into()]
    ));
}

#[test]
fn unreadable_journal_is_reported_not_treated_as_no_update() {
    let f = Fixture::new();
    for dir in ["apache", "mysql", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(dir)).unwrap();
    }
    std::fs::write(journal_path(&f.work), "invalid journal").unwrap();
    let s = status(Some(&f.root), &f.work);
    assert!(s.journal.is_none());
    assert!(
        s.error.as_deref().is_some_and(|e| e.contains("unreadable")),
        "{:?}",
        s.error
    );
    let rolled = with_rollback_journal(&f.root, &f.work, |_| Ok(()))
        .unwrap_err()
        .to_string();
    assert!(rolled.contains("unreadable"), "{rolled}");
    let finalized = finalize_with_version(Some(&f.root), &f.work, None, false, &|_| None)
        .unwrap_err()
        .to_string();
    assert!(finalized.contains("unreadable"), "{finalized}");
    assert_eq!(
        std::fs::read_to_string(journal_path(&f.work)).unwrap(),
        "invalid journal"
    );
}

#[test]
fn the_log_is_read_from_the_restart_offset() {
    let f = Fixture::new();
    let log = f.work.join("mysql_error.log");
    std::fs::write(&log, "[ERROR] before the restart\n[Note] after\n").unwrap();
    let from = "[ERROR] before the restart\n".len() as u64;
    assert_eq!(log_since(&log, from).unwrap(), "[Note] after\n");
    // Audit 2026-11-06: these used to read as "no errors".
    assert!(
        log_since(&log, 10_000).is_err(),
        "an offset past the end (log rotated) checks nothing"
    );
    let all = std::fs::metadata(&log).unwrap().len();
    assert!(
        log_since(&log, all).is_err(),
        "no new output after a restart checks nothing"
    );
    assert!(log_since(&f.work.join("missing.log"), 0)
        .unwrap_err()
        .to_string()
        .contains("isn't accepted"));
    assert!(
        require_readable_error_log(&f.work.join("no-install")).is_err(),
        "refused before anything stops"
    );
}

#[test]
fn status_offers_only_preparations_the_switch_would_accept() {
    let f = Fixture::new();
    for dir in ["apache", "mysql", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(dir)).unwrap();
    }
    super::super::release::save_pin(
        &f.work,
        super::super::release::MariaDbRelease {
            version: "10.11.19".into(),
            zip_name: "fixture.zip".into(),
            download_urls: Vec::new(),
            expected_sha256: String::new(),
            zip_size_bytes: None,
            release_date: None,
        },
    )
    .unwrap();
    let mut marker = serde_json::json!({
        "rehearsal_safety_version": prepare::REHEARSAL_SAFETY_VERSION,
        "version": "10.11.19", "from_version": "10.4.32", "install_root": f.base.join("another-install"),
        "prepared_dir": prepare::prepared_dir(&f.work, "10.11.19"), "source_my_ini_sha256": "",
        "inventory_file": prepare::inventory_path(&f.work, "10.11.19"), "ini_changes": [], "carried_over": [],
        "rehearsal": { "passed": true, "data_bytes": 0, "server_version": null, "schemas_checked": 0,
            "tables_checked": 0, "baseline_table_errors": [], "new_table_errors": [], "missing_tables": [],
            "log_errors": [], "logins_checked": [], "login_failures": [], "timings": crate::mariadb_update::prepare::Timings::default(), "kept_copy": null },
        "estimated_downtime_seconds": 0, "ready": true, "findings": [], "prepared_at": Utc::now(),
    });
    let path = prepare::marker_path(&f.work, "10.11.19");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
    assert!(
        prepare::load_marker(&f.work, "10.11.19").is_some_and(|m| m.ready),
        "fixture must parse"
    );
    // Ready, but for another install: the switch would refuse it, so it's not offered.
    assert!(status(Some(&f.root), &f.work).ready_versions.is_empty());
    marker
        .as_object_mut()
        .unwrap()
        .remove("rehearsal_safety_version");
    std::fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
    let error = check_prepared_for_install(&f.work, &f.root, "10.11.19")
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("predates rehearsal isolation"), "{error}");
}

#[test]
fn a_rolled_back_switch_is_offered_for_finalizing_apart_from_open_ones() {
    let f = Fixture::new();
    for dir in ["apache", "mysql", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(dir)).unwrap();
    }
    f.journal(SwitchStep::RolledBack).save(&f.work).unwrap();
    let s = status(Some(&f.root), &f.work);
    assert!(s.journal.is_none(), "a rollback isn't an update to resume");
    assert_eq!(s.rolled_back.map(|j| j.step), Some(SwitchStep::RolledBack));

    f.journal(SwitchStep::Switched).save(&f.work).unwrap();
    let s = status(Some(&f.root), &f.work);
    assert!(s.journal.is_some() && s.rolled_back.is_none());
}

/// Running or not, as given.
struct StateDb {
    running: std::cell::Cell<bool>,
    calls: RefCell<Vec<&'static str>>,
}
impl DbControl for StateDb {
    fn start(&self) -> Result<()> {
        self.calls.borrow_mut().push("start");
        self.running.set(true);
        Ok(())
    }
    fn stop(&self) -> Result<()> {
        self.calls.borrow_mut().push("stop");
        self.running.set(false);
        Ok(())
    }
    fn is_running(&self) -> bool {
        self.running.get()
    }
    fn describe(&self) -> String {
        "fake".into()
    }
}

#[test]
fn a_switch_that_failed_before_the_stop_never_stops_mariadb_to_roll_back() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.4.32", "original");
    f.mysql_folder("mysql-incoming-10.11.19", "10.11.19", "copy");
    let db = StateDb {
        running: true.into(),
        calls: RefCell::new(vec![]),
    };
    let mut journal = f.journal(SwitchStep::Started);
    f.rollback(&mut journal, &db).unwrap();
    assert!(
        db.calls.borrow().is_empty(),
        "no stop and start: {:?}",
        db.calls.borrow()
    );
    assert!(!journal.incoming_dir.exists());
    assert_eq!(journal.step, SwitchStep::RolledBack);
    assert_eq!(f.data(), "original");
}

#[test]
fn a_crash_between_the_stop_and_its_journal_write_starts_mariadb_again() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.4.32", "original");
    let db = StateDb {
        running: false.into(),
        calls: RefCell::new(vec![]),
    };
    let mut journal = f.journal(SwitchStep::Started);
    f.rollback(&mut journal, &db).unwrap();
    assert_eq!(*db.calls.borrow(), ["start"]);
}

#[test]
fn free_space_is_needed_and_must_be_readable() {
    assert!(space_problem(100, Some(50))
        .unwrap()
        .contains("not enough free space"));
    assert!(space_problem(100, None).unwrap().contains("couldn't read"));
    assert_eq!(space_problem(100, Some(100)), None);
}

#[test]
fn a_real_install_needs_its_folder_typed_in_the_library_too() {
    let f = Fixture::new();
    std::fs::create_dir_all(&f.root).unwrap();
    let error = match db_control(&f.root, "C:/somewhere-else", true, None) {
        Ok(_) => panic!("a mismatched typed folder must refuse"),
        Err(e) => e.to_string(),
    };
    assert!(error.contains("doesn't match"), "{error}");
}

#[test]
fn a_failed_rollback_says_whether_mariadb_is_running() {
    struct State(Option<bool>);
    impl DbControl for State {
        fn start(&self) -> Result<()> {
            Ok(())
        }
        fn stop(&self) -> Result<()> {
            Ok(())
        }
        fn is_running(&self) -> bool {
            self.0.unwrap_or(false)
        }
        fn running_state(&self) -> Result<bool> {
            self.0
                .ok_or_else(|| MigrateError::Other("service list unreadable".into()))
        }
        fn describe(&self) -> String {
            "fixture".into()
        }
    }
    let error = || MigrateError::Other("rename refused".into());
    assert!(with_server_state(error(), &State(Some(true)))
        .to_string()
        .ends_with("MariaDB is running"));
    let stopped = with_server_state(error(), &State(Some(false))).to_string();
    assert!(
        stopped.contains("rename refused") && stopped.contains("MariaDB is stopped"),
        "{stopped}"
    );
    assert!(with_server_state(error(), &State(None))
        .to_string()
        .contains("can't be told"));
}

/// The "not rolled back" outcomes (auto-rollback off, or a rollback that
/// failed) say whether MariaDB is running, so the operator knows if the sites
/// are down before choosing what to do.
#[test]
fn needs_rollback_outcomes_say_whether_the_server_is_running() {
    struct State(Option<bool>);
    impl DbControl for State {
        fn start(&self) -> Result<()> {
            Ok(())
        }
        fn stop(&self) -> Result<()> {
            Ok(())
        }
        fn is_running(&self) -> bool {
            self.0.unwrap_or(false)
        }
        fn running_state(&self) -> Result<bool> {
            self.0
                .ok_or_else(|| MigrateError::Other("service list unreadable".into()))
        }
        fn describe(&self) -> String {
            "fixture".into()
        }
    }
    assert_eq!(
        server_state_phrase(&State(Some(true))),
        "MariaDB is running"
    );
    assert!(server_state_phrase(&State(Some(false)))
        .contains("MariaDB is stopped, so sites that use it are down"));
    assert!(server_state_phrase(&State(None)).contains("can't be told"));
}

/// A live-server check whose version and table count are fixed answers.
fn live<'a>(
    version: &'a ProbeFn<'a>,
    tables: &'a CountFn<'a>,
    password_given: bool,
) -> LiveCheck<'a> {
    LiveCheck {
        version,
        tables,
        password_given,
    }
}

#[test]
fn finalize_refuses_to_delete_the_previous_mariadb_unless_the_new_one_answers() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.11.19", "new");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "old");
    for dir in ["apache", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(dir)).unwrap();
    }
    f.journal(SwitchStep::Switched).save(&f.work).unwrap();
    let typed = f.root.to_string_lossy().into_owned();
    let delete = Some((Some(typed.as_str()), true));
    let version = |root: &Path| std::fs::read_to_string(root.join("mysql/VERSION")).ok();
    let tables = |_: &Path| -> Result<usize> { Ok(12) };
    let down = |_: &Path| -> Result<String> { Err(MigrateError::Other("can't connect".into())) };
    let check = live(&down, &tables, false);
    let refused = finalize_checked(
        Some(&f.root),
        &f.work,
        delete,
        false,
        &version,
        Some(&check),
    )
    .unwrap_err()
    .to_string();
    assert!(refused.contains("rollback is still available"), "{refused}");
    assert!(f.root.join("mysql-previous-10.4.32").is_dir() && journal_path(&f.work).exists());
    let wrong = |_: &Path| Ok("10.4.32-MariaDB\n".to_string());
    let check = live(&wrong, &tables, false);
    assert!(finalize_checked(
        Some(&f.root),
        &f.work,
        delete,
        false,
        &version,
        Some(&check)
    )
    .is_err());
    let up = |_: &Path| Ok("10.11.19-MariaDB\n".to_string());
    let check = live(&up, &tables, false);
    let done = finalize_checked(
        Some(&f.root),
        &f.work,
        delete,
        false,
        &version,
        Some(&check),
    )
    .unwrap();
    assert_eq!(done.deleted, [f.root.join("mysql-previous-10.4.32")]);
}

#[test]
fn rollback_source_check_restores_a_folder_set_aside_by_a_crashed_finalize() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.11.19", "new");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "old");
    let journal = f.journal(SwitchStep::Switched);
    component_swap::set_aside_for_deletion(&journal.previous_dir).unwrap();
    assert!(!journal.previous_dir.exists());
    let version = |dir: &Path| std::fs::read_to_string(dir.join("VERSION")).ok();
    verify_rollback_source(&journal, &version).unwrap();
    assert!(journal.previous_dir.join("data").is_dir());
}

#[test]
fn a_reused_backup_message_states_its_age() {
    let m = backup_reuse_message(chrono::Duration::minutes(47));
    assert!(
        m.contains("47 minutes ago") && m.contains("not in it"),
        "{m}"
    );
}

#[test]
fn the_finalize_check_says_what_it_confirmed() {
    let root = Path::new(r"C:\no-such-xampp");
    let up = |_: &Path| Ok("10.11.19-MariaDB\n".to_string());
    let tables = |_: &Path| -> Result<usize> { Ok(12) };
    let confirmed =
        probe_new_server(root, "10.11.19", Some(12), &live(&up, &tables, true)).unwrap();
    assert!(
        confirmed.contains("reported version 10.11.19") && confirmed.contains("12 tables"),
        "{confirmed}"
    );

    let old = |_: &Path| Ok("10.6.4-MariaDB".to_string());
    let wrong =
        probe_new_server(root, "10.11.19", Some(12), &live(&old, &tables, true)).unwrap_err();
    assert!(
        wrong.to_string().contains("rollback is still available"),
        "{wrong}"
    );

    // An access-denied reply alone proves nothing without a MariaDB process
    // under this install.
    let denied_probe = |_: &Path| -> Result<String> {
        Err(MigrateError::Other(
            "ERROR 1045 (28000): Access denied for user 'root'".into(),
        ))
    };
    let denied = probe_new_server(
        root,
        "10.11.19",
        Some(12),
        &live(&denied_probe, &tables, false),
    );
    assert!(denied.is_err());
}

#[test]
fn finalize_refuses_when_the_new_server_holds_fewer_tables_than_the_old_one_did() {
    let root = Path::new(r"C:\no-such-xampp");
    let up = |_: &Path| Ok("10.11.19-MariaDB\n".to_string());
    let fewer = |_: &Path| -> Result<usize> { Ok(9) };
    let refused = probe_new_server(root, "10.11.19", Some(12), &live(&up, &fewer, true))
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("9 tables")
            && refused.contains("12")
            && refused.contains("rollback is still available"),
        "{refused}"
    );

    // More tables than before is normal (sites keep working).
    let more = |_: &Path| -> Result<usize> { Ok(15) };
    assert!(probe_new_server(root, "10.11.19", Some(12), &live(&up, &more, true)).is_ok());

    // An older journal has no baseline: the count is reported, not compared.
    let note = probe_new_server(root, "10.11.19", None, &live(&up, &fewer, true)).unwrap();
    assert!(note.contains("could not be compared"), "{note}");

    // A table count that can't be read blocks the delete.
    let broken = |_: &Path| -> Result<usize> { Err(MigrateError::Other("lost connection".into())) };
    let refused =
        probe_new_server(root, "10.11.19", Some(12), &live(&up, &broken, true)).unwrap_err();
    assert!(
        refused.to_string().contains("couldn't be counted"),
        "{refused}"
    );
}

#[test]
fn finalize_names_a_refused_root_password() {
    let root = Path::new(r"C:\no-such-xampp");
    let denied = |_: &Path| -> Result<String> {
        Err(MigrateError::Other(
            "ERROR 1045 (28000): Access denied for user 'root'".into(),
        ))
    };
    let tables = |_: &Path| -> Result<usize> { Ok(1) };
    let refused = probe_new_server(root, "10.11.19", Some(1), &live(&denied, &tables, true))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("refused the root password"), "{refused}");
}

fn page(status: Option<u16>) -> crate::health::HttpProbe {
    serde_json::from_value(serde_json::json!({
        "url": "http://localhost/shop/",
        "status": status,
    }))
    .unwrap()
}

/// Pass 14 L1: a page that's slow once after the restart (a cold buffer
/// pool) is checked again instead of rolling back a good upgrade; one that
/// keeps failing is still reported after the last attempt.
#[test]
fn pages_are_checked_again_after_the_restart_before_reporting_a_regression() {
    let baseline = vec![page(Some(200))];
    let mut answers = vec![vec![page(Some(200))], vec![page(None)]];
    let mut calls = 0;
    let found = http_regressions_after_restart(
        &baseline,
        || {
            calls += 1;
            answers.pop().unwrap()
        },
        3,
        Duration::ZERO,
    );
    assert!(found.is_empty(), "{found:?}");
    assert_eq!(calls, 2);

    let mut calls = 0;
    let found = http_regressions_after_restart(
        &baseline,
        || {
            calls += 1;
            vec![page(Some(500))]
        },
        3,
        Duration::ZERO,
    );
    assert_eq!(calls, 3);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("http://localhost/shop/"), "{found:?}");
}

#[test]
fn a_statement_naming_an_accented_table_goes_on_stdin_not_the_command_line() {
    let root = std::env::temp_dir().join(format!("xampp-sqlstdin-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(root.join("mysql").join("bin")).unwrap();
    std::fs::write(root.join("mysql/bin/my.ini"), "[mysqld]\nport=3399\n").unwrap();
    let (command, _guard) = stdin_command(&root, "mysql.exe", None, &["-N", "-B"]).unwrap();
    let args: Vec<String> = command
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(args.contains(&"-N".to_owned()) && args.contains(&UTF8_CLIENT.to_owned()));
    assert!(
        !args
            .iter()
            .any(|a| a.contains("café") || a.contains("TABLE")),
        "{args:?}"
    );
    let _ = std::fs::remove_dir_all(&root);

    // The script itself reaches the client's standard input, bytes intact.
    let mut echo = std::process::Command::new("findstr");
    echo.arg("^");
    let script = "ALTER TABLE `café`.`t``é` DISCARD TABLESPACE;\n";
    let reply = prepare::run_utf8_stdin(&mut echo, script).unwrap();
    assert_eq!(reply.trim_end(), script.trim_end());
}
