use super::*;

struct Fake {
    down: bool,
    /// Another server on the machine, or a failing process check: the
    /// database really stops, but `stopped()` can't confirm it.
    hidden: bool,
    events: Vec<&'static str>,
    fail: Option<&'static str>,
    before_state: Option<Box<dyn FnMut()>>,
    outcome: OfflineOutcome,
    /// PIDs of an earlier run's repair tool still running from the install.
    tools: Vec<u32>,
}
impl Fake {
    fn event(&mut self, name: &'static str) -> Result<()> {
        self.events.push(name);
        if self.fail == Some(name) {
            Err(blocked("injected failure"))
        } else {
            Ok(())
        }
    }
}
impl Runtime for Fake {
    fn binding(&self) -> Result<String> {
        Ok("fixture binding".into())
    }
    fn stopped(&mut self) -> Result<bool> {
        if let Some(hook) = &mut self.before_state {
            hook();
        }
        Ok(self.down && !self.hidden)
    }
    fn service_stopped(&mut self) -> Result<bool> {
        Ok(self.down)
    }
    fn stop(&mut self) -> Result<()> {
        self.event("stop")?;
        self.down = true;
        if self.hidden {
            return Err(blocked("MariaDB did not stop cleanly"));
        }
        Ok(())
    }
    fn backup(&mut self, destination: &Path) -> Result<FileInventory> {
        assert!(self.down);
        self.event("backup")?;
        std::fs::create_dir_all(destination.join("data/mysql"))?;
        std::fs::write(
            destination.join("data/mysql/db.MAD"),
            b"original database bytes",
        )?;
        Ok(FileInventory::capture(&destination.join("data"))?)
    }
    fn repair(&mut self, _: &Path) -> Result<OfflineOutcome> {
        assert!(self.down);
        self.event("repair")?;
        Ok(self.outcome)
    }
    fn start(&mut self) -> Result<()> {
        self.event("start")?;
        self.down = false;
        Ok(())
    }
    fn health(&mut self) -> Result<()> {
        self.event("health")
    }
    fn repair_tools_running(&mut self) -> Result<Vec<u32>> {
        Ok(self.tools.clone())
    }
}
fn fixture() -> (PathBuf, Journal, Fake) {
    let work = std::env::temp_dir().join(format!(
        "xampp-storage-repair-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&work).unwrap();
    let j = Journal {
        schema_version: 1,
        xampp_root: work.join("install"),
        version: "5.2.3".into(),
        step: Step::Planned,
        backup_dir: work.join("phpmyadmin-storage-backups/0123456789abcdef"),
        inventory: None,
        runtime_binding: "fixture binding".into(),
        offline_outcome: None,
    };
    (
        work,
        j,
        Fake {
            down: false,
            hidden: false,
            events: vec![],
            fail: None,
            before_state: None,
            outcome: OfflineOutcome::Repaired,
            tools: vec![],
        },
    )
}

#[test]
fn a_repair_tool_left_running_blocks_recovery_and_resume_until_it_exits() {
    let (work, mut j, mut fake) = fixture();
    let data = work.join("live-data");
    std::fs::create_dir_all(data.join("mysql")).unwrap();
    std::fs::write(data.join("mysql/db.MAD"), b"original database bytes").unwrap();
    fake.fail = Some("repair");
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    assert!(j.step == Step::Repairing && fake.down);
    // The app died; its aria_chk is still writing mysql.db.
    std::fs::write(data.join("mysql/db.MAD"), b"half repaired").unwrap();
    fake.events.clear();
    fake.fail = None;
    fake.tools = vec![4242];
    let step = j.step;

    let error = recover_with(&work, &mut j, &mut fake, &data)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("4242") && error.contains("still running"),
        "{error}"
    );
    let error = offline_repair(&work, &mut j, &mut fake)
        .unwrap_err()
        .to_string();
    assert!(error.contains("4242"), "{error}");
    // Nothing restored, repaired or started; the record stays open.
    assert!(fake.events.is_empty() && fake.down && j.step == step);
    assert_eq!(
        std::fs::read(data.join("mysql/db.MAD")).unwrap(),
        b"half repaired"
    );
    assert!(ensure_no_pending(&work).is_err());

    // Once it has exited, recovery proceeds as before.
    fake.tools.clear();
    recover_with(&work, &mut j, &mut fake, &data).unwrap();
    assert_eq!(fake.events, ["start", "health"]);
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn only_aria_tools_from_this_install_or_with_hidden_paths_count() {
    let root = std::env::temp_dir().join("xt-aria-root").join("xampp");
    let listing = format!(
        "10\t{}\n11\t{}\n12\t\n13\t{}\nnot-a-pid\t{}\n",
        root.join("mysql/bin/aria_chk.exe").display(),
        root.with_file_name("other-xampp")
            .join("mysql/bin/aria_chk.exe")
            .display(),
        root.join("mysql/bin/aria_p?ck.exe").display(),
        root.join("mysql/bin/aria_chk.exe").display(),
    );
    assert_eq!(repair_tool_pids_under(&listing, &root), [10, 12, 13]);
    assert!(repair_tool_pids_under("", &root).is_empty());
}
#[test]
fn backup_precedes_repair_and_startup_is_verified() {
    let (work, mut j, mut fake) = fixture();
    offline_repair(&work, &mut j, &mut fake).unwrap();
    assert_eq!(fake.events, ["stop", "backup", "repair", "start", "health"]);
    assert!(j.step == Step::Complete);
    assert_eq!(
        std::fs::read(j.backup_dir.join("data/mysql/db.MAD")).unwrap(),
        b"original database bytes"
    );
    assert!(status(&j.xampp_root, &work).unwrap().unwrap().step == Step::Complete);
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn a_clean_offline_check_restarts_and_closes_without_claiming_repair() {
    let (work, mut journal, mut fake) = fixture();
    fake.outcome = OfflineOutcome::NoDamage;
    assert_eq!(
        offline_repair(&work, &mut journal, &mut fake).unwrap(),
        OfflineOutcome::NoDamage
    );
    assert!(journal.step == Step::Abandoned && !fake.down);
    assert_eq!(fake.events, ["stop", "backup", "repair", "start", "health"]);
    let saved = status(&journal.xampp_root, &work).unwrap().unwrap();
    assert_eq!(saved.offline_outcome, Some(OfflineOutcome::NoDamage));
    saved
        .inventory
        .as_ref()
        .unwrap()
        .verify(&saved.backup_dir.join("data"))
        .unwrap();
    ensure_no_pending(&work).unwrap();
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn a_clean_check_outcome_survives_failed_start_or_health_and_resume_never_repairs_again() {
    for failure in ["start", "health"] {
        let (work, mut journal, mut fake) = fixture();
        fake.outcome = OfflineOutcome::NoDamage;
        fake.fail = Some(failure);
        offline_repair(&work, &mut journal, &mut fake).unwrap_err();
        let mut saved = status(&journal.xampp_root, &work).unwrap().unwrap();
        assert!(saved.step == Step::Starting);
        assert_eq!(saved.offline_outcome, Some(OfflineOutcome::NoDamage));
        assert!(ensure_no_pending(&work).is_err());
        fake.events.clear();
        fake.fail = None;
        assert_eq!(
            offline_repair(&work, &mut saved, &mut fake).unwrap(),
            OfflineOutcome::NoDamage
        );
        assert!(
            !fake.events.contains(&"repair")
                && !fake.events.contains(&"stop")
                && !fake.events.contains(&"backup")
        );
        assert!(saved.step == Step::Abandoned && !fake.down);
        ensure_no_pending(&work).unwrap();
        std::fs::remove_dir_all(work).unwrap();
    }
}

#[test]
fn legacy_starting_records_without_an_outcome_resume_without_repairing() {
    let (work, mut journal, mut fake) = fixture();
    fake.fail = Some("start");
    offline_repair(&work, &mut journal, &mut fake).unwrap_err();
    let path = work.join(JOURNAL);
    let mut legacy = serde_json::to_value(&journal).unwrap();
    legacy.as_object_mut().unwrap().remove("offline_outcome");
    std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let mut saved = status(&journal.xampp_root, &work).unwrap().unwrap();
    assert_eq!(saved.offline_outcome, None);
    fake.events.clear();
    fake.fail = None;
    assert_eq!(
        offline_repair(&work, &mut saved, &mut fake).unwrap(),
        OfflineOutcome::Repaired
    );
    assert_eq!(fake.events, ["start", "health"]);
    assert!(saved.step == Step::Complete);
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn an_existing_repair_can_recover_during_a_legacy_unfinished_full_upgrade() {
    let (work, journal, _) = fixture();
    std::fs::create_dir_all(&journal.xampp_root).unwrap();
    let mut session = crate::cutover_wizard::start_session(
        work.clone(),
        work.with_extension("production"),
        "8.2.12".into(),
        work.with_extension("old"),
        false,
    )
    .unwrap();
    session.promote_live_completed = true;
    crate::cutover_wizard::save_session(&mut session).unwrap();
    assert!(pending_for_repair(&journal.xampp_root, &work, &journal.version).is_err());
    crate::component_swap::save_journal(&work.join(JOURNAL), &journal).unwrap();
    assert!(
        pending_for_repair(&journal.xampp_root, &work, &journal.version)
            .unwrap()
            .is_some()
    );
    assert!(pending_for_repair(&journal.xampp_root, &work, "5.2.4").is_err());
    std::fs::remove_dir_all(work).unwrap();
}
#[test]
fn stop_or_backup_failure_cannot_reach_repair() {
    for failure in ["stop", "backup"] {
        let (work, mut j, mut fake) = fixture();
        fake.fail = Some(failure);
        assert!(offline_repair(&work, &mut j, &mut fake).is_err());
        assert!(!fake.events.contains(&"repair"));
        std::fs::remove_dir_all(work).unwrap();
    }
}

#[test]
fn a_failed_backup_starts_the_untouched_database_again_and_can_be_retried() {
    let (work, mut j, mut fake) = fixture();
    fake.fail = Some("backup");
    let error = offline_repair(&work, &mut j, &mut fake)
        .unwrap_err()
        .to_string();
    assert_eq!(fake.events, ["stop", "backup", "start", "health"]);
    assert!(!fake.down, "MariaDB is running again");
    assert!(j.step == Step::Abandoned && j.step.is_closed());
    ensure_no_pending(&work).unwrap();
    assert!(recovery_status_in(&work)
        .unwrap()
        .is_some_and(|status| status.step.is_closed()));
    assert!(
        error.contains("injected failure") && error.contains("started again"),
        "{error}"
    );
    // The retry stops and backs up afresh, then repairs.
    fake.fail = None;
    fake.events.clear();
    j = Journal {
        step: Step::Planned,
        inventory: None,
        backup_dir: work.join("phpmyadmin-storage-backups/fedcba9876543210"),
        ..j
    };
    offline_repair(&work, &mut j, &mut fake).unwrap();
    assert_eq!(fake.events, ["stop", "backup", "repair", "start", "health"]);
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn a_failed_stop_does_not_start_anything() {
    let (work, mut j, mut fake) = fixture();
    fake.fail = Some("stop");
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    assert_eq!(fake.events, ["stop"]);
    std::fs::remove_dir_all(work).unwrap();
}

/// Fake with a second injected failure and a binding that can change once
/// the database is down.
struct Wrapped {
    inner: Fake,
    fail_start: bool,
    binding_changes_when_down: bool,
}
impl Runtime for Wrapped {
    fn binding(&self) -> Result<String> {
        Ok(if self.binding_changes_when_down && self.inner.down {
            "changed".into()
        } else {
            "fixture binding".into()
        })
    }
    fn stopped(&mut self) -> Result<bool> {
        self.inner.stopped()
    }
    fn service_stopped(&mut self) -> Result<bool> {
        self.inner.service_stopped()
    }
    fn stop(&mut self) -> Result<()> {
        self.inner.stop()
    }
    fn backup(&mut self, d: &Path) -> Result<FileInventory> {
        self.inner.backup(d)
    }
    fn repair(&mut self, b: &Path) -> Result<OfflineOutcome> {
        self.inner.repair(b)
    }
    fn start(&mut self) -> Result<()> {
        if self.fail_start {
            self.inner.events.push("start");
            return Err(blocked("start refused"));
        }
        self.inner.start()
    }
    fn health(&mut self) -> Result<()> {
        self.inner.health()
    }
}

#[test]
fn a_failed_restart_after_a_failed_backup_says_so() {
    let (work, mut j, mut fake) = fixture();
    fake.fail = Some("backup");
    let mut runtime = Wrapped {
        inner: fake,
        fail_start: true,
        binding_changes_when_down: false,
    };
    let error = offline_repair(&work, &mut j, &mut runtime)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("couldn't be started again") && error.contains("start refused"),
        "{error}"
    );
    assert!(runtime.inner.down && j.step < Step::Repairing);
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn an_unverified_health_check_does_not_claim_the_start_request_failed_or_close_recovery() {
    let (work, mut journal, mut fake) = fixture();
    journal.step = Step::Stopped;
    crate::component_swap::save_journal(&work.join(JOURNAL), &journal).unwrap();
    fake.down = true;
    fake.fail = Some("health");
    let error =
        restart_if_untouched(&work, &mut journal, &mut fake, blocked("backup failed")).to_string();
    assert_eq!(fake.events, ["start", "health"]);
    assert!(!fake.down);
    assert!(
        error.contains("start request succeeded") && error.contains("may be running"),
        "{error}"
    );
    assert!(!journal.step.is_closed() && ensure_no_pending(&work).is_err());
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn a_changed_runtime_after_the_stop_keeps_the_database_down() {
    let (work, mut j, mut fake) = fixture();
    fake.fail = Some("backup");
    let mut runtime = Wrapped {
        inner: fake,
        fail_start: false,
        binding_changes_when_down: true,
    };
    assert!(offline_repair(&work, &mut j, &mut runtime).is_err());
    assert_eq!(runtime.inner.events, ["stop", "backup"]);
    assert!(runtime.inner.down);
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn not_enough_space_for_the_backup_is_refused_before_anything_stops() {
    let gib = 1u64 << 30;
    assert!(backup_space_problem(10 * gib, Some(5 * gib))
        .unwrap()
        .contains("nothing was stopped"));
    assert!(backup_space_problem(10 * gib, Some(20 * gib)).is_none());
    // Free space unknown: refused too, since the backup runs stopped.
    assert!(backup_space_problem(10 * gib, None)
        .unwrap()
        .contains("couldn't read"));
}
#[test]
fn failed_repair_preserves_backup_and_resumes_without_copying_it_again() {
    let (work, mut j, mut fake) = fixture();
    fake.fail = Some("repair");
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    assert!(fake.down && j.step == Step::Repairing);
    fake.fail = None;
    fake.events.clear();
    offline_repair(&work, &mut j, &mut fake).unwrap();
    assert_eq!(fake.events, ["repair", "start", "health"]);
    std::fs::remove_dir_all(work).unwrap();
}
#[test]
fn changed_backup_blocks_retry_and_startup_failure_does_not_repeat_repair() {
    let (work, mut j, mut fake) = fixture();
    fake.fail = Some("repair");
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    std::fs::write(j.backup_dir.join("data/mysql/db.MAD"), "tampered").unwrap();
    fake.fail = None;
    fake.events.clear();
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    assert!(fake.events.is_empty());
    std::fs::remove_dir_all(work).unwrap();
    let (work, mut j, mut fake) = fixture();
    fake.fail = Some("start");
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    assert!(j.step == Step::Starting);
    fake.fail = None;
    fake.events.clear();
    offline_repair(&work, &mut j, &mut fake).unwrap();
    assert_eq!(fake.events, ["start", "health"]);
    std::fs::remove_dir_all(work).unwrap();
}
#[test]
fn journal_paths_and_cross_component_operations_fail_closed() {
    let (work, mut j, _) = fixture();
    crate::component_swap::save_journal(&work.join(JOURNAL), &j).unwrap();
    assert!(crate::component_swap::ensure_no_other_update(
        &work,
        crate::component_swap::Component::Php
    )
    .is_err());
    assert!(ensure_no_pending(&work).is_err());
    assert!(crate::component_swap::ensure_no_other_update(
        &work,
        crate::component_swap::Component::StorageRepair
    )
    .is_ok());
    j.backup_dir = work.join("outside");
    crate::component_swap::save_journal(&work.join(JOURNAL), &j).unwrap();
    assert!(status(&j.xampp_root, &work).is_err());
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn changed_runtime_binding_prevents_recovery_before_any_side_effect() {
    let (work, mut journal, mut fake) = fixture();
    journal.runtime_binding = "changed inputs".into();
    assert!(offline_repair(&work, &mut journal, &mut fake).is_err());
    assert!(fake.events.is_empty());
    assert!(!work.join(JOURNAL).exists());
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn offline_layout_rejects_external_paths_includes_and_alternate_server_groups() {
    let (work, journal, _) = fixture();
    for file in [
        "mysql/data/mysql/db.MAI",
        "mysql/data/mysql/db.MAD",
        "mysql/bin/aria_chk.exe",
        "mysql/bin/mysqld.exe",
    ] {
        let path = journal.xampp_root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"fixture").unwrap();
    }
    let data = journal
        .xampp_root
        .join("mysql/data")
        .to_string_lossy()
        .replace('\\', "/");
    let ini = format!("[mysqld]\ndatadir=\"{data}\"\n[client]\nport=3319\n");
    assert!(validate_layout(&journal.xampp_root, &ini).is_ok());
    for extra in [
        "!include other.ini\n",
        "[server]\ndatadir=elsewhere\n",
        "[mysqld-10.4]\ndatadir=elsewhere\n",
    ] {
        assert!(validate_layout(&journal.xampp_root, &(ini.clone() + extra)).is_err());
    }
    assert!(validate_layout(&journal.xampp_root, "[mysqld]\ndatadir=C:/different-data\n").is_err());
    std::fs::remove_dir_all(work).unwrap();
}
#[test]
fn authorization_precedes_any_database_or_tool_action() {
    let (work, j, _) = fixture();
    std::fs::create_dir_all(&j.xampp_root).unwrap();
    let result = repair(Options {
        root: &j.xampp_root,
        work: &work.join("work"),
        version: "5.2.3",
        typed_path: "different",
        approved: true,
        allow_offline_repair: true,
        password: "never-log-me",
    });
    assert!(result.err().unwrap().to_string().contains("typed folder"));
    assert!(!work.join("work").join(JOURNAL).exists());
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn a_shutdown_that_took_effect_but_cant_be_confirmed_starts_mariadb_again() {
    let (work, mut j, mut fake) = fixture();
    fake.hidden = true;
    let error = offline_repair(&work, &mut j, &mut fake)
        .unwrap_err()
        .to_string();
    assert_eq!(
        fake.events,
        ["stop", "start", "health"],
        "the service says stopped, so it's started"
    );
    assert!(!fake.down);
    assert!(j.step == Step::Abandoned && j.step.is_closed());
    assert!(error.contains("started again"), "{error}");
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn an_unconfirmed_shutdown_says_so_instead_of_claiming_nothing_stopped() {
    struct Unknown(Fake);
    impl Runtime for Unknown {
        fn binding(&self) -> Result<String> {
            self.0.binding()
        }
        fn stopped(&mut self) -> Result<bool> {
            Err(blocked("process check failed"))
        }
        fn service_stopped(&mut self) -> Result<bool> {
            Err(blocked("service list failed"))
        }
        fn stop(&mut self) -> Result<()> {
            self.0.stop()?;
            Err(blocked("MariaDB did not stop cleanly"))
        }
        fn backup(&mut self, d: &Path) -> Result<FileInventory> {
            self.0.backup(d)
        }
        fn repair(&mut self, b: &Path) -> Result<OfflineOutcome> {
            self.0.repair(b)
        }
        fn start(&mut self) -> Result<()> {
            self.0.start()
        }
        fn health(&mut self) -> Result<()> {
            self.0.health()
        }
    }
    let (work, mut j, fake) = fixture();
    let mut runtime = Unknown(fake);
    let error = offline_repair(&work, &mut j, &mut runtime)
        .unwrap_err()
        .to_string();
    assert!(
        !runtime.0.events.contains(&"start"),
        "never starts a database it can't see"
    );
    assert!(
        error.contains("asked to shut down") && error.contains("sc query"),
        "{error}"
    );
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn a_failed_repair_can_be_recovered_by_putting_the_backup_back_and_starting() {
    let (work, mut j, mut fake) = fixture();
    let data = work.join("live-data");
    std::fs::create_dir_all(data.join("mysql")).unwrap();
    std::fs::write(data.join("mysql/db.MAD"), b"original database bytes").unwrap();
    fake.fail = Some("repair");
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    assert!(j.step == Step::Repairing && fake.down);
    // The repair tool had changed the file before failing.
    std::fs::write(data.join("mysql/db.MAD"), b"half repaired").unwrap();
    fake.events.clear();
    let report = recover_with(&work, &mut j, &mut fake, &data).unwrap();
    assert_eq!(
        report.restored_files,
        [PathBuf::from("mysql").join("db.MAD")]
    );
    assert_eq!(
        std::fs::read(data.join("mysql/db.MAD")).unwrap(),
        b"original database bytes"
    );
    assert_eq!(fake.events, ["start", "health"]);
    assert!(j.step == Step::Abandoned && j.step.is_closed());
    ensure_no_pending(&work).unwrap();
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn recovery_of_a_database_started_by_hand_only_closes_the_record() {
    let (work, mut j, mut fake) = fixture();
    j.step = Step::Repairing;
    let report = recover_with(&work, &mut j, &mut fake, &work.join("unused")).unwrap();
    assert!(report.restored_files.is_empty());
    assert_eq!(fake.events, ["health"]);
    assert!(j.step == Step::Abandoned);
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn a_new_repair_refuses_an_intentionally_stopped_database_without_starting_it() {
    let (work, _, mut fake) = fixture();
    fake.down = true;
    let error = require_running_for_new_repair(false, &mut fake)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("corruption cannot be inferred")
            && error.contains("Nothing was repaired or started"),
        "{error}"
    );
    assert!(fake.down && fake.events.is_empty() && !work.join(JOURNAL).exists());
    require_running_for_new_repair(true, &mut fake).unwrap();
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn shutdown_resolution_waits_for_pending_states_and_preserves_unknown_state() {
    let mut states = [
        ShutdownState::Pending,
        ShutdownState::Pending,
        ShutdownState::Stopped,
    ]
    .into_iter();
    let mut pauses = 0;
    assert!(wait_shutdown_resolution(
        Duration::from_secs(1),
        || Ok(states.next().unwrap()),
        || pauses += 1
    )
    .unwrap());
    assert_eq!(pauses, 2);
    assert!(!wait_shutdown_resolution(
        Duration::ZERO,
        || Ok(ShutdownState::Running),
        || panic!("must not wait")
    )
    .unwrap());
    assert!(wait_shutdown_resolution(
        Duration::ZERO,
        || Ok(ShutdownState::Pending),
        || panic!("timeout must return")
    )
    .is_err());
    assert!(wait_shutdown_resolution(
        Duration::ZERO,
        || Err(blocked("state unreadable")),
        || panic!("must not wait")
    )
    .is_err());
}

#[test]
fn a_stop_that_finishes_late_restarts_without_repair_but_an_unresolved_stop_stays_open() {
    struct Delayed {
        inner: Fake,
        unresolved: bool,
    }
    impl Runtime for Delayed {
        fn binding(&self) -> Result<String> {
            self.inner.binding()
        }
        fn stopped(&mut self) -> Result<bool> {
            self.inner.stopped()
        }
        fn service_stopped(&mut self) -> Result<bool> {
            self.inner.service_stopped()
        }
        fn stop(&mut self) -> Result<()> {
            self.inner.events.push("stop");
            Err(blocked("shutdown reply lost"))
        }
        fn wait_after_stop_failure(&mut self) -> Result<bool> {
            let mut checks = 0;
            let down = wait_shutdown_resolution(
                Duration::from_secs(u64::from(!self.unresolved)),
                || {
                    checks += 1;
                    Ok(if self.unresolved || checks == 1 {
                        ShutdownState::Pending
                    } else {
                        ShutdownState::Stopped
                    })
                },
                || {},
            )?;
            self.inner.down = down;
            Ok(down)
        }
        fn backup(&mut self, path: &Path) -> Result<FileInventory> {
            self.inner.backup(path)
        }
        fn repair(&mut self, path: &Path) -> Result<OfflineOutcome> {
            self.inner.repair(path)
        }
        fn start(&mut self) -> Result<()> {
            self.inner.start()
        }
        fn health(&mut self) -> Result<()> {
            self.inner.health()
        }
    }
    for unresolved in [false, true] {
        let (work, mut journal, fake) = fixture();
        let mut runtime = Delayed {
            inner: fake,
            unresolved,
        };
        let error = offline_repair(&work, &mut journal, &mut runtime)
            .unwrap_err()
            .to_string();
        assert!(
            !runtime.inner.events.contains(&"repair") && !runtime.inner.events.contains(&"backup")
        );
        if unresolved {
            assert_eq!(runtime.inner.events, ["stop"]);
            assert!(
                error.contains("recovery remains open") && !journal.step.is_closed(),
                "{error}"
            );
            assert!(ensure_no_pending(&work).is_err());
        } else {
            assert_eq!(runtime.inner.events, ["stop", "start", "health"]);
            assert!(
                error.contains("started again") && journal.step.is_closed(),
                "{error}"
            );
            ensure_no_pending(&work).unwrap();
        }
        std::fs::remove_dir_all(work).unwrap();
    }
}

#[cfg(windows)]
#[test]
fn a_failed_repair_intent_checkpoint_restarts_the_untouched_database() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let (work, mut journal, mut fake) = fixture();
    fake.down = true;
    journal.inventory = Some(fake.backup(&journal.backup_dir).unwrap());
    journal.step = Step::BackedUp;
    fake.down = true;
    fake.events.clear();
    let tracking = work.join(JOURNAL);
    let held = std::rc::Rc::new(std::cell::RefCell::new(None));
    let held_from_hook = held.clone();
    let mut checks = 0;
    fake.before_state = Some(Box::new(move || {
        checks += 1;
        if checks == 4 {
            *held_from_hook.borrow_mut() = Some(
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ)
                    .open(&tracking)
                    .unwrap(),
            );
        }
    }));
    let error = offline_repair(&work, &mut journal, &mut fake)
        .unwrap_err()
        .to_string();
    assert_eq!(fake.events, ["start", "health"]);
    assert!(!fake.down && error.contains("started again"), "{error}");
    drop(held.borrow_mut().take());
    let on_disk = status(&journal.xampp_root, &work).unwrap().unwrap();
    assert!(
        on_disk.step == Step::BackedUp,
        "failed persistence retains recovery evidence"
    );
    assert!(ensure_no_pending(&work).is_err());
    recover_with(&work, &mut journal, &mut fake, &work.join("unused")).unwrap();
    ensure_no_pending(&work).unwrap();
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn recovery_refuses_newer_database_writes_before_restoring_any_file() {
    for change in ["changed", "new", "missing"] {
        let (work, mut journal, mut fake) = fixture();
        let data = work.join("live-data");
        std::fs::create_dir_all(data.join("mysql")).unwrap();
        std::fs::write(data.join("mysql/db.MAD"), b"original database bytes").unwrap();
        std::fs::write(data.join("ibdata1"), b"original rows").unwrap();
        journal.inventory = Some(FileInventory::capture(&data).unwrap());
        let backup = journal.backup_dir.join("data");
        std::fs::create_dir_all(backup.join("mysql")).unwrap();
        std::fs::copy(data.join("mysql/db.MAD"), backup.join("mysql/db.MAD")).unwrap();
        std::fs::copy(data.join("ibdata1"), backup.join("ibdata1")).unwrap();
        journal.step = Step::Repairing;
        fake.down = true;
        std::fs::write(data.join("mysql/db.MAD"), b"partial repair to preserve").unwrap();
        match change {
            "changed" => std::fs::write(data.join("ibdata1"), b"new customer orders").unwrap(),
            "new" => {
                std::fs::create_dir_all(data.join("newdb")).unwrap();
                std::fs::write(data.join("newdb/t.ibd"), b"new table").unwrap();
            }
            "missing" => std::fs::remove_file(data.join("ibdata1")).unwrap(),
            _ => unreachable!(),
        }
        let before = FileInventory::capture(&data).unwrap();
        let error = recover_with(&work, &mut journal, &mut fake, &data)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("could lose newer writes"),
            "{change}: {error}"
        );
        before.verify(&data).unwrap();
        assert!(fake.events.is_empty() && fake.down);
        std::fs::remove_dir_all(work).unwrap();
    }
}

#[test]
fn recovery_preserves_the_partial_repair_before_restoring_the_privilege_table() {
    let (work, mut journal, mut fake) = fixture();
    let data = work.join("live-data");
    std::fs::create_dir_all(data.join("mysql")).unwrap();
    std::fs::write(data.join("mysql/db.MAD"), b"original database bytes").unwrap();
    fake.fail = Some("repair");
    offline_repair(&work, &mut journal, &mut fake).unwrap_err();
    std::fs::write(data.join("mysql/db.MAD"), b"partial repair").unwrap();
    std::fs::write(data.join("mysql/db.TMD"), b"repair temporary").unwrap();
    recover_with(&work, &mut journal, &mut fake, &data).unwrap();
    assert!(!data.join("mysql/db.TMD").exists());
    let displaced = journal.backup_dir.join("recovery-displaced/mysql");
    assert!(std::fs::read_dir(displaced)
        .unwrap()
        .any(|entry| { std::fs::read(entry.unwrap().path()).unwrap() == b"repair temporary" }));
    assert!(!fake.down);
    assert_eq!(
        std::fs::read(journal.backup_dir.join("recovery-displaced/mysql/db.MAD")).unwrap(),
        b"partial repair"
    );
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn resuming_a_repair_never_stops_a_database_started_since_the_backup() {
    let (work, mut journal, mut fake) = fixture();
    fake.fail = Some("repair");
    offline_repair(&work, &mut journal, &mut fake).unwrap_err();
    fake.down = false;
    fake.fail = None;
    fake.events.clear();
    let error = offline_repair(&work, &mut journal, &mut fake)
        .unwrap_err()
        .to_string();
    assert!(error.contains("ran again"), "{error}");
    assert!(fake.events.is_empty() && !fake.down);
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn launch_discovers_repairs_without_saved_install_settings_and_reports_corrupt_evidence() {
    let (work, mut journal, _) = fixture();
    journal.step = Step::Stopping;
    crate::component_swap::save_journal(&work.join(JOURNAL), &journal).unwrap();
    assert!(recovery_status_in(&work).unwrap().is_some());
    std::fs::write(work.join(JOURNAL), b"corrupt").unwrap();
    let error = recovery_status_in(&work).err().unwrap().to_string();
    assert!(error.contains("MariaDB may be stopped"), "{error}");
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn a_non_ascii_install_path_is_refused_before_anything() {
    crate::safety_io::require_supported_paths(Path::new(r"D:\xampp"), Path::new(r"D:\work"))
        .unwrap();
    let refused = crate::safety_io::require_supported_paths(
        Path::new(r"D:\Développement\xampp"),
        Path::new(r"D:\work"),
    )
    .unwrap_err()
    .to_string();
    assert!(
        refused.contains("ASCII") && refused.contains("nothing was changed"),
        "{refused}"
    );
}

#[cfg(windows)]
#[test]
fn a_hung_repair_tool_probe_is_a_refusal_not_a_hang() {
    let mut cmd = crate::platform::command("ping.exe");
    cmd.args(["-n", "30", "127.0.0.1"]);
    let started = Instant::now();
    let error = run_repair_tool_probe(&mut cmd, Duration::from_millis(500))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("could not check for a running repair tool")
            && error.contains("nothing was changed"),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}
