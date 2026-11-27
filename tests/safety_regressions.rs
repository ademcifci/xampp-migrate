#![allow(clippy::disallowed_methods)]
//! Deterministic acceptance tests for the independent review fixes.
use std::path::{Path, PathBuf};
use xampp_toolbox::{file_inventory::FileInventory, safety_io};

struct Fixture(PathBuf);

#[test]
fn phpmyadmin_new_storage_mutations_refuse_pending_full_upgrades_before_preparation_or_sql() {
    use xampp_toolbox::{
        autopilot::*,
        cutover_wizard::*,
        phpmyadmin_update::{schema, storage_repair},
    };
    for state in [
        "wizard",
        "marker",
        "running",
        "needs_rollback",
        "interrupted",
        "site_regressions",
        "completed",
    ] {
        let f = Fixture::new();
        let root = f.0.join("xampp");
        let work = f.0.join("work");
        let old = f.0.join("old");
        std::fs::create_dir_all(&root).unwrap();
        let mut session = start_session(
            work.clone(),
            root.clone(),
            "8.2.12".into(),
            old.clone(),
            false,
        )
        .unwrap();
        if state == "marker" {
            std::fs::rename(&root, &old).unwrap();
            std::fs::create_dir(&root).unwrap();
            safety_io::atomic_write(
                &work.join("cutover-wizard/promote-incomplete.json"),
                &serde_json::to_vec(&serde_json::json!({"schema_version":1,"session":session}))
                    .unwrap(),
            )
            .unwrap();
        } else {
            session.promote_live_completed = true;
            save_session(&mut session).unwrap();
        }
        if !matches!(state, "wizard" | "marker") {
            // Use the public file format to exercise the actual persisted run guard.
            let inputs: AutopilotInputs = serde_json::from_value(serde_json::json!({
                "production_root": root, "work_root": work, "rollback_root": old, "staged_version": "8.2.12"
            })).unwrap();
            let mut run = AutopilotRun::new(inputs);
            let mut cutover = CutoverRun::new(false, true, true);
            cutover.state = serde_json::from_value(serde_json::json!(state)).unwrap();
            run.cutover = Some(cutover);
            safety_io::atomic_write(&run_path(&work), &serde_json::to_vec(&run).unwrap()).unwrap();
        }
        let typed = root.to_string_lossy();
        let error = schema::create_missing(&root, &work, "5.2.3", &typed, true, None)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("full upgrade") || error.contains("cutover wizard"),
            "{state}: {error}"
        );
        let error = storage_repair::repair(storage_repair::Options {
            root: &root,
            work: &work,
            version: "5.2.3",
            typed_path: &typed,
            approved: true,
            allow_offline_repair: true,
            password: "fixture",
        })
        .err()
        .unwrap()
        .to_string();
        assert!(
            error.contains("full upgrade") || error.contains("cutover wizard"),
            "{state}: {error}"
        );
        assert!(!work.join(storage_repair::JOURNAL).exists());
    }
}
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "xampp-safety-regression-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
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
fn independent_changes_refuse_disk_recovery_evidence_and_unreadable_sessions() {
    use xampp_toolbox::{component_swap::ensure_no_full_upgrade_open, cutover_wizard::*};
    for kind in ["promotion", "rollback", "corrupt", "unsupported", "stale"] {
        let f = Fixture::new();
        let root = f.0.join("xampp");
        let work = f.0.join("work");
        let rollback = f.0.join("old");
        std::fs::create_dir_all(&root).unwrap();
        let session = start_session(
            work.clone(),
            root.clone(),
            "8.2.12".into(),
            rollback.clone(),
            false,
        )
        .unwrap();
        let journal_dir = work.join("cutover-wizard");
        std::fs::create_dir_all(&journal_dir).unwrap();
        match kind {
            "promotion" | "stale" => {
                if kind == "promotion" {
                    std::fs::rename(&root, &rollback).unwrap();
                }
                std::fs::write(
                    journal_dir.join("promote-incomplete.json"),
                    serde_json::to_vec(&serde_json::json!({"schema_version":1,"session":session}))
                        .unwrap(),
                )
                .unwrap();
            }
            "rollback" => {
                std::fs::write(journal_dir.join("rollback-recovery.json"), serde_json::to_vec(&serde_json::json!({"schema_version":1,"session":session,"displaced":f.0.join("displaced"),"original_directory_id":"fixture","restored":false})).unwrap()).unwrap();
            }
            "corrupt" => {
                std::fs::write(session_path(&work), b"broken").unwrap();
            }
            _ => {
                let mut value = serde_json::to_value(session).unwrap();
                value["schema_version"] = serde_json::json!(99);
                std::fs::write(session_path(&work), serde_json::to_vec(&value).unwrap()).unwrap();
            }
        }
        if kind == "stale" {
            assert!(ensure_no_full_upgrade_open(&work).is_ok());
            start_session(work.clone(), root, "8.2.12".into(), rollback, false).unwrap();
            assert!(!journal_dir.join("promote-incomplete.json").exists());
            assert!(std::fs::read_dir(work.join("reports")).unwrap().any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("cutover-wizard-session.json-")));
        } else {
            assert!(
                ensure_no_full_upgrade_open(&work).is_err(),
                "{kind} was ignored"
            );
        }
    }
}

#[test]
fn nonexistent_dot_path_and_aliases_cannot_hide_overlap() {
    let f = Fixture::new();
    let prod = f.0.join("production");
    std::fs::create_dir(&prod).unwrap();
    let work = f.0.join("missing/../production/work");
    assert!(safety_io::separate(&prod, &work).is_err());
    assert!(!work.exists(), "validation must not create output");
    assert!(safety_io::separate(&prod, &f.0.join("production-old/work")).is_ok());
}

#[test]
fn hashes_detect_same_length_corruption_and_truncation() {
    let f = Fixture::new();
    let file = f.0.join("site.php");
    std::fs::write(&file, b"good").unwrap();
    let inventory = FileInventory::capture(&f.0).unwrap();
    inventory.verify(&f.0).unwrap();
    std::fs::write(&file, b"evil").unwrap();
    assert!(inventory.verify(&f.0).is_err());
    std::fs::write(&file, b"").unwrap();
    assert!(inventory.verify(&f.0).is_err());
}

#[test]
fn inventory_rejects_paths_outside_the_recorded_root() {
    let f = Fixture::new();
    let inventory: FileInventory = serde_json::from_value(serde_json::json!({"schema_version":1, "files":[{"path":"../elsewhere", "bytes":0, "sha256":""}]})).unwrap();
    assert!(inventory.verify(&f.0).is_err());
}

#[test]
fn locks_exclude_an_independent_thread_but_allow_nested_helpers() {
    let f = Fixture::new();
    let owned = safety_io::operation_lock(&f.0).unwrap();
    let nested = safety_io::operation_lock(&f.0).unwrap();
    drop(owned); // ownership must survive out-of-order guard destruction
    let path = f.0.clone();
    assert!(
        std::thread::spawn(move || safety_io::operation_lock(&path).is_err())
            .join()
            .unwrap()
    );
    drop(nested);
    let path = f.0.clone();
    assert!(
        std::thread::spawn(move || safety_io::operation_lock(&path).is_ok())
            .join()
            .unwrap()
    );
}

#[test]
fn lock_child_process() {
    let Some(path) = std::env::var_os("XAMPP_REVIEW_LOCK_CHILD") else {
        return;
    };
    assert!(safety_io::operation_lock(Path::new(&path)).is_err());
}

#[test]
fn locks_exclude_an_independent_process() {
    let f = Fixture::new();
    let _owned = safety_io::operation_lock(&f.0).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "lock_child_process", "--quiet"])
        .env("XAMPP_REVIEW_LOCK_CHILD", &f.0)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn durable_replacement_keeps_valid_complete_json() {
    let f = Fixture::new();
    let path = f.0.join("state.json");
    for n in 0..10 {
        safety_io::atomic_write(
            &path,
            serde_json::to_vec(&serde_json::json!({"generation":n}))
                .unwrap()
                .as_slice(),
        )
        .unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["generation"], n);
    }
}

#[test]
fn server_endpoint_uses_server_section_not_client_port() {
    let f = Fixture::new();
    let file = f.0.join("mysql/bin/my.ini");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        file,
        "[client]\nport=3306\n[mysqld]\nport=3399\nbind-address=127.0.0.1\n",
    )
    .unwrap();
    assert_eq!(
        xampp_toolbox::production_endpoints::parse_mariadb_endpoint(&f.0).port,
        3399
    );
    let mut command = std::process::Command::new("mysql.exe");
    let _defaults = xampp_toolbox::production_endpoints::configure_client(
        &mut command,
        &f.0,
        Some("synthetic-only"),
    )
    .unwrap();
    let args: Vec<_> = command
        .get_args()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    assert!(
        args[0].starts_with("--defaults-extra-file=") && args[0].ends_with(".cnf"),
        "expected password cnf first: {args:?}"
    );
    assert!(!args.iter().any(|s| s == "--no-defaults"));
    assert!(!args.iter().any(|s| s.contains("defaults-file=")));
    assert!(args.contains(&"--port=3399".into()));
    assert!(args.iter().all(|s| !s.contains("synthetic-only")));
}

#[test]
fn ambiguous_endpoint_config_fails_closed_and_ipv6_stays_ipv6() {
    let f = Fixture::new();
    let path = f.0.join("mysql/bin/my.ini");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    for config in [
        "!include other.ini\n",
        "[mysqld]\nport=not-a-port\n",
        "[mysqld]\nbind-address=database.example\n",
        "[mysqld]\nport=3306\n[mariadb-10.4]\nport=3399\n",
    ] {
        std::fs::write(&path, config).unwrap();
        assert!(xampp_toolbox::production_endpoints::configure_client(
            &mut std::process::Command::new("mysql.exe"),
            &f.0,
            None
        )
        .is_err());
    }
    std::fs::write(path, "[mysqld]\nport=3399\nbind-address=::\n").unwrap();
    let mut command = std::process::Command::new("mysql.exe");
    xampp_toolbox::production_endpoints::configure_client(&mut command, &f.0, None).unwrap();
    assert!(command.get_args().any(|arg| arg == "--host=::1"));
}

#[test]
fn missing_test_database_is_not_valid_resume_output() {
    let f = Fixture::new();
    assert!(!xampp_toolbox::test_db::initialization_valid(&f.0));
    assert!(!xampp_toolbox::test_db::import_valid(
        &f.0,
        &f.0.join("backup")
    ));
}

#[test]
fn legacy_ready_run_requires_the_new_rehearsal_task() {
    use xampp_toolbox::autopilot::{AutopilotInputs, AutopilotRun, PrepareTask, RunState};
    let f = Fixture::new();
    let inputs: AutopilotInputs = serde_json::from_value(serde_json::json!({"work_root":f.0, "production_root":f.0.join("prod"), "rollback_root":f.0.join("old"), "staged_version":"8.2.12"})).unwrap();
    let mut run = AutopilotRun::new(inputs);
    run.state = RunState::ReadyForReview;
    run.tests_reviewed = true;
    run.tasks
        .retain(|r| r.task != PrepareTask::AssembleTestSites);
    std::fs::write(
        xampp_toolbox::autopilot::run_path(&f.0),
        serde_json::to_vec(&run).unwrap(),
    )
    .unwrap();
    let migrated = xampp_toolbox::autopilot::load_run(&f.0).unwrap().unwrap();
    assert_eq!(migrated.state, RunState::Failed);
    assert!(!migrated.tests_reviewed);
    assert_eq!(
        migrated.record(PrepareTask::AssembleTestSites).status,
        xampp_toolbox::autopilot::TaskStatus::Pending
    );
}

#[test]
fn damaged_session_can_load_its_durable_previous_copy() {
    use xampp_toolbox::cutover_wizard::{load_session, save_session, start_session};
    let f = Fixture::new();
    let work = f.0.join("work");
    let mut session = start_session(
        work.clone(),
        f.0.join("prod"),
        "8.2.12".into(),
        f.0.join("old"),
        false,
    )
    .unwrap();
    save_session(&mut session).unwrap();
    std::fs::write(work.join("cutover-wizard-session.json"), b"{damaged").unwrap();
    assert_eq!(load_session(&work).unwrap().created_at, session.created_at);
}

#[test]
fn damaged_and_missing_session_can_load_recovery_journal() {
    use xampp_toolbox::cutover_wizard::{load_session, start_session};
    let f = Fixture::new();
    let work = f.0.join("work");
    let session = start_session(
        work.clone(),
        f.0.join("prod"),
        "8.2.12".into(),
        f.0.join("old"),
        false,
    )
    .unwrap();
    std::fs::create_dir_all(work.join("cutover-wizard")).unwrap();
    safety_io::atomic_write(
        &work.join("cutover-wizard/promote-incomplete.json"),
        &serde_json::to_vec(&serde_json::json!({"session":session})).unwrap(),
    )
    .unwrap();
    std::fs::remove_file(work.join("cutover-wizard-session.json")).unwrap();
    assert_eq!(load_session(&work).unwrap().created_at, session.created_at);
}
