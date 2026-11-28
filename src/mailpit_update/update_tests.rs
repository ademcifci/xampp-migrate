//! Tests for the Mailpit update and finalize, against a fake machine (no
//! network, no real program, no real task).
use std::path::{Path, PathBuf};

use super::env::fake::FakeEnv;
use super::journal::{self, Step};
use super::layout::{self, Ports};
use super::release::tests::{good_zip, listing, make_zip, sha256_hex, FakeNet};
use super::release::{self, RELEASES_URL};
use super::setup::{self, SetupOptions, SetupOutcome};
use super::update::{self, UpdateOptions, UpdateOutcome, UpdateReport};
use super::{task, Common};
use crate::module_process::ProcessControl;

const OLD_DB: &[u8] = b"messages written by 1.34.0";
const OLD_LOG: &[u8] = b"log of 1.34.0";
const NEW_EXE: &[u8] = b"MZ the 1.35.0 program";

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    work: PathBuf,
    typed: String,
    env: FakeEnv,
    net: FakeNet,
}

impl Fixture {
    /// 1.34.0 set up (with a task when asked), holding messages, and 1.35.0
    /// pinned. `running` says whether it runs when the update begins.
    fn new(running: bool, with_task: bool) -> Self {
        let base = std::env::temp_dir().join(format!("xt-mpupd-{:016x}", rand::random::<u64>()));
        let root = base.join("xampp");
        let work = base.join("work");
        for d in ["apache", "htdocs", "mysql", "php"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::create_dir_all(&work).unwrap();
        let old_zip = good_zip();
        let new_zip = make_zip(&[
            ("mailpit.exe", NEW_EXE),
            ("LICENSE", b"MIT 2"),
            ("README.md", b"# Mailpit 1.35"),
        ]);
        let mut net = FakeNet::default();
        net.texts.insert(
            RELEASES_URL.to_owned(),
            Ok(listing(&[
                (
                    "v1.35.0",
                    false,
                    Some(format!("sha256:{}", sha256_hex(&new_zip))),
                ),
                (
                    "v1.34.0",
                    false,
                    Some(format!("sha256:{}", sha256_hex(&old_zip))),
                ),
            ])),
        );
        net.files.insert(release::zip_url("1.34.0"), old_zip);
        net.files.insert(release::zip_url("1.35.0"), new_zip);
        release::pin_with(&net, &work, "1.34.0", true).unwrap();
        release::pin_with(&net, &work, "1.35.0", true).unwrap();
        let env = FakeEnv::new(&root, false, false);
        let typed = root.display().to_string();
        let f = Self {
            base,
            root,
            work,
            typed,
            env,
            net,
        };
        let report = setup::setup_with(
            &f.env,
            &f.net,
            &SetupOptions {
                xampp_root: Some(&f.root),
                work_root: &f.work,
                version: "1.34.0",
                start_with_windows: with_task,
                php_test: false,
                auto_rollback: true,
                ports: Ports::default(),
                typed_root: &f.typed,
                allow_production_writes: true,
            },
        )
        .unwrap();
        assert!(matches!(report.outcome, SetupOutcome::Done));
        std::fs::write(layout::db_path(&f.root), OLD_DB).unwrap();
        std::fs::write(layout::log_path(&f.root), OLD_LOG).unwrap();
        if !running {
            f.env.procs.stop(&layout::exe(&f.root)).unwrap();
        }
        // The program the new release's test start and restart report.
        *f.env.version.borrow_mut() = "1.35.0".into();
        f.env.calls.borrow_mut().clear();
        f.env.tasks.calls.borrow_mut().clear();
        f.env.elevation_asked.borrow_mut().clear();
        f
    }

    fn opts(&self) -> UpdateOptions<'_> {
        UpdateOptions {
            xampp_root: Some(&self.root),
            work_root: &self.work,
            version: "1.35.0",
            auto_rollback: true,
            typed_root: &self.typed,
            allow_production_writes: true,
            allow_same_version: false,
        }
    }

    fn common(&self) -> Common<'_> {
        Common {
            xampp_root: Some(&self.root),
            work_root: &self.work,
            typed_root: &self.typed,
            allow_production_writes: true,
        }
    }

    fn update(&self) -> crate::Result<UpdateReport> {
        update::update_with(&self.env, &self.net, &self.opts())
    }

    fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(&self.root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    fn names_without_failed(&self) -> Vec<String> {
        self.names()
            .into_iter()
            .filter(|n| !n.starts_with(layout::FAILED_PREFIX))
            .collect()
    }

    fn running(&self) -> usize {
        self.env.procs.count(&layout::exe(&self.root))
    }

    fn previous(&self) -> PathBuf {
        update::previous_dir(&self.root, "1.34.0")
    }

    fn version_on_disk(&self) -> String {
        layout::load_json(&self.root).unwrap().unwrap().version
    }

    fn journal_step(&self) -> Option<Step> {
        journal::load_journal(&self.work).unwrap().map(|j| j.step)
    }

    fn exe_bytes(&self) -> Vec<u8> {
        std::fs::read(layout::exe(&self.root)).unwrap()
    }

    fn assert_old_is_back(&self, before: &[String], was_running: bool) {
        assert_eq!(
            self.names_without_failed(),
            before,
            "the folder isn't as it was"
        );
        assert_eq!(self.version_on_disk(), "1.34.0");
        assert_eq!(self.exe_bytes(), b"MZ fake mailpit program");
        assert_eq!(std::fs::read(layout::db_path(&self.root)).unwrap(), OLD_DB);
        assert_eq!(
            std::fs::read(layout::log_path(&self.root)).unwrap(),
            OLD_LOG
        );
        assert!(
            !layout::dir(&self.root).join(update::DB_BACKUP_DIR).exists(),
            "the update's own database copy is left behind"
        );
        assert_eq!(self.running(), usize::from(was_running));
        assert_eq!(self.journal_step(), Some(Step::RolledBack));
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn done(report: &UpdateReport) {
    assert!(
        matches!(report.outcome, UpdateOutcome::Done),
        "{:?}",
        report.outcome
    );
}

// ---- the good path -------------------------------------------------------------------

#[test]
fn update_moves_the_messages_and_logs_across_and_starts_the_new_version() {
    let f = Fixture::new(true, false);
    let before = f.names();
    let report = f.update().unwrap();
    done(&report);
    assert_eq!(
        (report.from_version.as_str(), report.version.as_str()),
        ("1.34.0", "1.35.0")
    );
    assert_eq!(f.exe_bytes(), NEW_EXE);
    assert_eq!(f.version_on_disk(), "1.35.0");
    let json = layout::load_json(&f.root).unwrap().unwrap();
    assert_eq!(
        json.sha256,
        release::find_pinned(&f.work, "1.35.0").unwrap().sha256
    );
    assert_eq!(
        json.exe_sha256,
        crate::hash::sha256_file(&layout::exe(&f.root)).unwrap()
    );
    assert!(json.files.contains(&"LICENSE".to_owned()));
    assert_eq!(json.args, layout::install_args(&f.root, Ports::default()));
    // Moved, not copied: the previous folder no longer has data or logs.
    assert_eq!(std::fs::read(layout::db_path(&f.root)).unwrap(), OLD_DB);
    assert_eq!(std::fs::read(layout::log_path(&f.root)).unwrap(), OLD_LOG);
    let previous = f.previous();
    assert!(!previous.join("data").exists() && !previous.join("logs").exists());
    assert_eq!(
        std::fs::read(previous.join(layout::EXE_NAME)).unwrap(),
        b"MZ fake mailpit program"
    );
    // A copy of the database was kept for a rollback.
    assert_eq!(
        std::fs::read(previous.join(update::DB_BACKUP_DIR).join("mailpit.db")).unwrap(),
        OLD_DB
    );
    assert_eq!(f.running(), 1);
    assert_eq!(report.messages_before, report.messages_after);
    assert!(report.was_running);
    assert_eq!(f.journal_step(), Some(Step::Done));
    let mut expected = before;
    expected.push("mailpit-previous-1.34.0".into());
    expected.sort();
    assert_eq!(f.names(), expected);
    assert!(!f
        .names()
        .iter()
        .any(|n| n.starts_with(layout::INCOMING_PREFIX)));
    // The scripts are unchanged: the arguments are the same.
    assert!(layout::start_bat_path(&f.root).is_file());
}

#[test]
fn a_stopped_mailpit_is_updated_and_left_stopped() {
    let f = Fixture::new(false, false);
    let starts_before = f.env.procs.calls.borrow().len();
    let report = f.update().unwrap();
    done(&report);
    assert!(!report.was_running);
    assert_eq!(f.running(), 0);
    assert_eq!(f.exe_bytes(), NEW_EXE);
    assert_eq!(std::fs::read(layout::db_path(&f.root)).unwrap(), OLD_DB);
    assert!(
        !f.env.procs.calls.borrow()[starts_before..]
            .iter()
            .any(|c| c.starts_with("start ")),
        "it must not be started"
    );
}

#[test]
fn a_task_is_left_alone_and_needs_administrator_rights() {
    let f = Fixture::new(false, true);
    f.env.elevated.set(false);
    let before = f.names();
    let err = f.update().err().unwrap().to_string();
    assert!(err.contains("administrator"), "{err}");
    assert_eq!(f.names(), before);
    assert_eq!(f.journal_step(), Some(Step::Done), "only set up's journal");
    f.env.elevated.set(true);
    let report = f.update().unwrap();
    done(&report);
    let tasks = f.env.tasks.tasks.borrow();
    assert!(task::is_ours(tasks.get(task::TASK_NAME).unwrap(), &f.root));
    assert_eq!(
        layout::load_json(&f.root)
            .unwrap()
            .unwrap()
            .task_name
            .as_deref(),
        Some(task::TASK_NAME)
    );
    let calls = f.env.tasks.calls.borrow().join(" ");
    assert!(
        !calls.contains("register") && !calls.contains("delete"),
        "{calls}"
    );
}

// ---- rollback at each step --------------------------------------------------------------

#[test]
fn incomplete_snapshot_never_replaces_the_original_database() {
    let f = Fixture::new(false, false);
    *f.env.fail_at.borrow_mut() = Some("update_backup_copy".into());
    let report = f.update().unwrap();
    assert!(matches!(report.outcome, UpdateOutcome::RolledBack { .. }));
    assert!(!report.journal.data_backed_up);
    assert_eq!(std::fs::read(layout::db_path(&f.root)).unwrap(), OLD_DB);
}

#[test]
fn rollback_retries_after_old_folder_rename_and_partial_database_copy() {
    for checkpoint in ["rollback_old_renamed", "rollback_database_copy"] {
        let f = Fixture::new(false, false);
        let data = layout::dir(&f.root).join("data");
        std::fs::write(data.join("mailpit.db-shm"), b"old shm").unwrap();
        done(&f.update().unwrap());
        std::fs::write(data.join("mailpit.db"), b"new db").unwrap();
        std::fs::write(data.join("mailpit.db-wal"), b"new wal").unwrap();
        let mut j = journal::load_journal(&f.work).unwrap().unwrap();
        j.set(&f.work, Step::Moved).unwrap();
        *f.env.fail_at.borrow_mut() = Some(checkpoint.into());
        assert!(update::rollback_with(&f.env, &mut j, &f.work).is_err());
        assert!(data.parent().unwrap().join(update::DB_BACKUP_DIR).is_dir());
        *f.env.fail_at.borrow_mut() = None;
        let mut j = journal::load_journal(&f.work).unwrap().unwrap();
        assert_eq!(j.step, Step::Moved);
        update::rollback_with(&f.env, &mut j, &f.work).unwrap();
        assert_eq!(std::fs::read(data.join("mailpit.db")).unwrap(), OLD_DB);
        assert_eq!(
            std::fs::read(data.join("mailpit.db-shm")).unwrap(),
            b"old shm"
        );
        assert!(!data.join("mailpit.db-wal").exists());
        assert_eq!(j.step, Step::RolledBack);
    }
}

#[test]
fn a_failure_at_every_step_puts_the_old_mailpit_back() {
    for was_running in [true, false] {
        for step in [
            "update_started",
            "update_incoming",
            "update_stopped",
            "update_between_renames",
            "update_swapped",
            "update_moved",
            "update_restarted",
        ] {
            let f = Fixture::new(was_running, false);
            let before = f.names();
            *f.env.fail_at.borrow_mut() = Some(step.to_owned());
            let report = f.update().unwrap();
            assert!(
                matches!(report.outcome, UpdateOutcome::RolledBack { .. }),
                "{step}: {:?}",
                report.outcome
            );
            *f.env.fail_at.borrow_mut() = None;
            f.assert_old_is_back(&before, was_running);
        }
    }
}

#[test]
fn a_new_version_that_reports_the_wrong_version_is_rolled_back() {
    let f = Fixture::new(true, false);
    let before = f.names();
    // After the old one is stopped, whatever starts says it is another version.
    *f.env.version_after.borrow_mut() = Some(("update_stopped".into(), "1.34.9".into()));
    let report = f.update().unwrap();
    match &report.outcome {
        UpdateOutcome::RolledBack { reason } => assert!(reason.contains("1.34.9"), "{reason}"),
        other => panic!("{other:?}"),
    }
    f.assert_old_is_back(&before, true);
}

#[test]
fn a_new_version_that_never_answers_is_rolled_back_and_the_old_one_runs_again() {
    let f = Fixture::new(true, false);
    let before = f.names();
    *f.env.silence_after.borrow_mut() = Some("update_moved".into());
    let report = f.update().unwrap();
    assert!(matches!(report.outcome, UpdateOutcome::RolledBack { .. }));
    // The old one is back (it answers again once silence no longer applies).
    f.env.never_answers.set(false);
    f.assert_old_is_back(&before, true);
}

#[test]
fn a_rollback_puts_the_old_database_back_as_it_was_even_if_the_new_version_changed_it() {
    let f = Fixture::new(false, false);
    done(&f.update().unwrap());
    // The new version "migrated" the database.
    std::fs::write(layout::db_path(&f.root), b"migrated by 1.35.0").unwrap();
    let mut j = journal::load_journal(&f.work).unwrap().unwrap();
    j.step = Step::Moved;
    let r = update::rollback_with(&f.env, &mut j, &f.work).unwrap();
    assert!(
        r.restored
            .iter()
            .any(|l| l.contains("database was put back")),
        "{:?}",
        r.restored
    );
    assert_eq!(std::fs::read(layout::db_path(&f.root)).unwrap(), OLD_DB);
    assert_eq!(f.exe_bytes(), b"MZ fake mailpit program");
    assert!(
        f.names()
            .iter()
            .any(|n| n.starts_with(layout::FAILED_PREFIX)),
        "the new folder is set aside, not deleted"
    );
}

#[test]
fn a_rollback_moves_the_new_versions_wal_aside_and_keeps_only_the_old_database_files() {
    let f = Fixture::new(false, false);
    std::fs::write(
        layout::db_path(&f.root).with_extension("db-shm"),
        b"old shm",
    )
    .unwrap();
    done(&f.update().unwrap());
    let data = layout::dir(&f.root).join("data");
    std::fs::write(data.join("mailpit.db"), b"migrated by 1.35.0").unwrap();
    std::fs::write(data.join("mailpit.db-wal"), b"new wal").unwrap();
    let mut j = journal::load_journal(&f.work).unwrap().unwrap();
    j.step = Step::Moved;
    let r = update::rollback_with(&f.env, &mut j, &f.work).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);
    let mut names: Vec<String> = std::fs::read_dir(layout::dir(&f.root).join("data"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["mailpit.db", "mailpit.db-shm"]);
    assert_eq!(std::fs::read(layout::db_path(&f.root)).unwrap(), OLD_DB);
    assert_eq!(
        std::fs::read(data.join("mailpit.db-shm")).unwrap(),
        b"old shm"
    );
    let failed = r.failed_dirs.first().expect("a failed folder");
    assert_eq!(
        std::fs::read(failed.join("data.after-update").join("mailpit.db-wal")).unwrap(),
        b"new wal"
    );
}

#[test]
fn a_version_that_cant_be_compared_is_refused() {
    let f = Fixture::new(false, false);
    let mut json = layout::load_json(&f.root).unwrap().unwrap();
    json.version = "nightly".into();
    std::fs::write(
        layout::json_path(&f.root),
        serde_json::to_vec_pretty(&json).unwrap(),
    )
    .unwrap();
    assert_refused(&f, "can't tell whether");
}

#[test]
fn available_update_is_the_newest_pinned_version_newer_than_the_installed_one() {
    let f = Fixture::new(false, false);
    let got = update::available_update(&f.root, &f.work).unwrap();
    assert_eq!(got.version, "1.35.0");
    // Up to date after the update.
    done(&f.update().unwrap());
    assert!(update::available_update(&f.root, &f.work).is_none());
    // Nothing installed.
    assert!(update::available_update(&f.base.join("nowhere"), &f.work).is_none());
}

// ---- crash and recover ------------------------------------------------------------------

#[test]
fn an_interrupted_update_is_recovered_from_the_journal_at_every_step() {
    for step in [
        "update_incoming",
        "update_stopped",
        "update_between_renames",
        "update_swapped",
        "update_moved",
    ] {
        let f = Fixture::new(true, false);
        let before = f.names();
        *f.env.fail_at.borrow_mut() = Some(step.to_owned());
        let mut opts = f.opts();
        opts.auto_rollback = false;
        let report = update::update_with(&f.env, &f.net, &opts).unwrap();
        assert!(
            matches!(report.outcome, UpdateOutcome::NeedsRollback { .. }),
            "{step}"
        );
        // A new run is refused until it is recovered.
        *f.env.fail_at.borrow_mut() = None;
        let err = f.update().err().unwrap().to_string();
        assert!(err.contains("updating Mailpit was interrupted"), "{err}");
        let recovered = setup::recover_on(&f.env, Some(&f.root), &f.work, &f.typed, true).unwrap();
        assert_eq!(recovered.action, "rolled_back");
        f.assert_old_is_back(&before, true);
    }
}

// ---- the scripts ---------------------------------------------------------------------------

#[test]
fn a_start_script_is_rewritten_only_when_its_content_changes_and_it_is_still_the_old_one() {
    // Identical content: the file isn't touched.
    let f = Fixture::new(false, false);
    let bat = layout::start_bat_path(&f.root);
    let same = std::fs::read(&bat).unwrap();
    done(&f.update().unwrap());
    assert_eq!(std::fs::read(&bat).unwrap(), same);
    assert!(journal::load_journal(&f.work)
        .unwrap()
        .unwrap()
        .bats_rewritten
        .is_empty());

    // An earlier release wrote other arguments: the script is rewritten.
    let f = Fixture::new(false, false);
    let mut json = layout::load_json(&f.root).unwrap().unwrap();
    json.args.push("--smtp-auth-accept-any".into());
    layout::save_json(&f.root, &json).unwrap();
    let bat = layout::start_bat_path(&f.root);
    let old = layout::start_bat_for(&f.root, &json.args);
    std::fs::write(&bat, &old).unwrap();
    done(&f.update().unwrap());
    assert_eq!(
        std::fs::read(&bat).unwrap(),
        layout::start_bat(&f.root, Ports::default())
    );

    // A rollback after that writes the old script back.
    let f = Fixture::new(false, false);
    let mut json = layout::load_json(&f.root).unwrap().unwrap();
    json.args.push("--smtp-auth-accept-any".into());
    layout::save_json(&f.root, &json).unwrap();
    let bat = layout::start_bat_path(&f.root);
    let old = layout::start_bat_for(&f.root, &json.args);
    std::fs::write(&bat, &old).unwrap();
    *f.env.fail_at.borrow_mut() = Some("update_moved".into());
    let report = f.update().unwrap();
    assert!(matches!(report.outcome, UpdateOutcome::RolledBack { .. }));
    assert_eq!(std::fs::read(&bat).unwrap(), old);

    // A script someone edited is left alone, with a note.
    let f = Fixture::new(false, false);
    let mut json = layout::load_json(&f.root).unwrap().unwrap();
    json.args.push("--smtp-auth-accept-any".into());
    layout::save_json(&f.root, &json).unwrap();
    std::fs::write(layout::start_bat_path(&f.root), b"@echo my own script\r\n").unwrap();
    let report = f.update().unwrap();
    done(&report);
    assert_eq!(
        std::fs::read(layout::start_bat_path(&f.root)).unwrap(),
        b"@echo my own script\r\n"
    );
    assert!(report.warnings.iter().any(|w| w.contains("left alone")));
}

// ---- refusals, each before any change -----------------------------------------------------------

fn assert_refused(f: &Fixture, needle: &str) {
    let before = f.names();
    let step = f.journal_step();
    let err = match f.update() {
        Err(e) => e.to_string(),
        Ok(r) => panic!(
            "wanted a refusal containing {needle:?}, got {:?}",
            r.outcome
        ),
    };
    assert!(err.contains(needle), "wanted {needle:?} in {err}");
    assert_eq!(f.names(), before, "the folder changed");
    assert_eq!(f.journal_step(), step);
    assert_eq!(f.exe_bytes(), b"MZ fake mailpit program");
}

#[test]
fn updates_that_cant_go_ahead_are_refused_before_anything_changes() {
    // Same version.
    let f = Fixture::new(true, false);
    let mut opts = f.opts();
    opts.version = "1.34.0";
    let before = f.names();
    let err = update::update_with(&f.env, &f.net, &opts)
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("isn't newer"), "{err}");
    assert_eq!(f.names(), before);

    // Not pinned.
    let mut opts = f.opts();
    opts.version = "1.99.0";
    assert!(update::update_with(&f.env, &f.net, &opts)
        .err()
        .unwrap()
        .to_string()
        .contains("isn't pinned"));

    // A kept copy or unfinished folder from before.
    std::fs::create_dir_all(f.previous()).unwrap();
    assert_refused(&f, "left over from an earlier update");
    std::fs::remove_dir_all(f.previous()).unwrap();
    std::fs::create_dir_all(layout::incoming_dir(&f.root, "1.35.0")).unwrap();
    assert_refused(&f, "left over from an earlier update");
    std::fs::remove_dir_all(layout::incoming_dir(&f.root, "1.35.0")).unwrap();

    // Mailpit that this app didn't set up.
    let g = Fixture::new(false, false);
    std::fs::remove_file(layout::json_path(&g.root)).unwrap();
    let err = g.update().err().unwrap().to_string();
    assert!(err.contains("nothing to update"), "{err}");

    // A test start that fails.
    let h = Fixture::new(false, false);
    h.env.fail_op("free_ports");
    assert_refused(&h, "no free port");
    h.env.fail.borrow_mut().clear();

    // Not authorised.
    let i = Fixture::new(false, false);
    let mut opts = i.opts();
    opts.allow_production_writes = false;
    assert!(update::update_with(&i.env, &i.net, &opts)
        .err()
        .unwrap()
        .to_string()
        .contains("production-write"));
    let mut opts = i.opts();
    opts.typed_root = "D:\\somewhere else";
    assert!(update::update_with(&i.env, &i.net, &opts)
        .err()
        .unwrap()
        .to_string()
        .contains("typed folder"));
}

#[test]
fn the_same_version_is_accepted_only_when_a_test_asks_for_it() {
    let f = Fixture::new(true, false);
    *f.env.version.borrow_mut() = "1.34.0".into();
    let mut opts = f.opts();
    opts.version = "1.34.0";
    opts.allow_same_version = true;
    let report = update::update_with(&f.env, &f.net, &opts).unwrap();
    done(&report);
    assert_eq!(f.running(), 1);
}

// ---- finalize ------------------------------------------------------------------------------------

#[test]
fn finalize_keeps_the_previous_folder_by_default_and_deletes_it_on_request() {
    let f = Fixture::new(false, false);
    // Nothing to finish yet.
    let r = update::finalize_with(&f.env, &f.common(), true).unwrap();
    assert!(r.deleted.is_empty() && r.message.contains("no kept copy"));
    done(&f.update().unwrap());
    let kept = update::finalize_with(&f.env, &f.common(), false).unwrap();
    assert_eq!(kept.kept, vec![f.previous()]);
    assert!(f.previous().is_dir());
    assert!(kept.message.contains("--delete-old"));
    let deleted = update::finalize_with(&f.env, &f.common(), true).unwrap();
    assert_eq!(deleted.deleted, vec![f.previous()]);
    assert!(!f.previous().exists());
    assert!(!f
        .names()
        .iter()
        .any(|n| n.starts_with(crate::component_swap::DELETING_PREFIX)));
    // The live Mailpit and its messages are untouched.
    assert_eq!(f.exe_bytes(), NEW_EXE);
    assert_eq!(std::fs::read(layout::db_path(&f.root)).unwrap(), OLD_DB);
}

#[test]
fn finalize_refuses_while_a_program_runs_from_the_previous_folder_and_without_authorization() {
    let f = Fixture::new(false, false);
    done(&f.update().unwrap());
    f.env.procs.add(&f.previous().join(layout::EXE_NAME));
    let err = update::finalize_with(&f.env, &f.common(), true)
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("running from"), "{err}");
    assert!(f.previous().is_dir());
    f.env.procs.running.borrow_mut().clear();
    let mut c = f.common();
    c.allow_production_writes = false;
    assert!(update::finalize_with(&f.env, &c, true)
        .err()
        .unwrap()
        .to_string()
        .contains("production-write"));
    assert!(f.previous().is_dir());
}

#[test]
fn the_previous_folder_isnt_taken_for_the_live_mailpit() {
    // A Mailpit running from the previous folder isn't found as "the" Mailpit.
    let f = Fixture::new(false, false);
    done(&f.update().unwrap());
    f.env.procs.add(&f.previous().join(layout::EXE_NAME));
    assert_eq!(f.running(), 0);
    let _ = Path::new("");
}
