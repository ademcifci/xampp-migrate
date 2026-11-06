use super::tests::temp_session;
use super::*;

#[test]
fn shutdown_proof_requires_new_output_and_the_current_session_stop() {
    let mut session = temp_session("shutdown-evidence");
    let root = &session.production_root;
    std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
    std::fs::create_dir_all(root.join("mysql/data")).unwrap();
    std::fs::write(root.join("mysql/bin/my.ini"), "[mysqld]\n").unwrap();
    let log = root.join("mysql/data/mysql_error.log");
    std::fs::write(&log, "older Shutdown complete\n").unwrap();
    let events = std::cell::RefCell::new(Vec::new());
    let begin = || {
        crate::mariadb_update::shutdown::UpgradeShutdown::begin_with(root, |args| {
            events
                .borrow_mut()
                .push(if args[0] == "-e" { "set" } else { "verify" });
            Ok("0".into())
        })
        .unwrap()
    };
    let report = || StepRunReport {
        step: WizardStepId::StopProductionServices,
        summary: String::new(),
        dry_run: false,
        skipped: false,
        report_path: None,
        planned_commands: vec![],
    };
    assert!(stop_with_shutdown_proof(
        &session,
        Some(begin()),
        |_| panic!("stopped: nothing to restore"),
        || Ok(report())
    )
    .is_err());
    events.borrow_mut().clear();
    let restored = std::cell::Cell::new(false);
    assert!(stop_with_shutdown_proof(
        &session,
        Some(begin()),
        |_| restored.set(true),
        || Err(MigrateError::Other("stop failed".into()))
    )
    .is_err());
    assert!(restored.get(), "a failed stop puts the shutdown mode back");
    assert!(!session
        .work_root
        .join("cutover-wizard/snapshot-complete.json")
        .exists());
    events.borrow_mut().clear();
    let shutdown = begin();
    let stopped = stop_with_shutdown_proof(
        &session,
        Some(shutdown),
        |_| panic!("stopped: nothing to restore"),
        || {
            events.borrow_mut().push("stop");
            std::fs::write(&log, "older Shutdown complete\nnew Shutdown complete\n")?;
            Ok(report())
        },
    )
    .unwrap();
    assert_eq!(*events.borrow(), ["verify", "set", "verify", "stop"]);
    assert!(require_shutdown_proof(&session).is_err());
    session
        .history
        .push(crate::cutover_wizard::session::StepRecord {
            step: WizardStepId::StopProductionServices,
            outcome: StepOutcome::Completed,
            at: Utc::now(),
            summary: String::new(),
            report_path: stopped.report_path,
        });
    require_shutdown_proof(&session).unwrap();
    session.created_at += chrono::Duration::seconds(1);
    assert!(require_shutdown_proof(&session).is_err());
    session.created_at -= chrono::Duration::seconds(1);
    std::fs::write(log, "restarted then crashed").unwrap();
    assert!(require_shutdown_proof(&session).is_err());
    std::fs::remove_dir_all(&session.production_root).unwrap();
    std::fs::remove_dir_all(&session.work_root).unwrap();
}

#[test]
fn rollback_restart_survives_reload_without_stopping_or_swapping_again() {
    for failed in ["mysql", "apache", "crash", "legacy"] {
        let mut session = temp_session("rollback-restart");
        session.rollback_root = session.production_root.with_extension("old");
        for (root, name) in [
            (&session.production_root, "new"),
            (&session.rollback_root, "old"),
        ] {
            std::fs::create_dir_all(root).unwrap();
            std::fs::write(root.join(name), name).unwrap();
        }
        session.promote_live_completed = true;
        save_session(&mut session).unwrap();
        if matches!(failed, "crash" | "legacy") {
            restore_rollback_files(&session).unwrap();
            if failed == "legacy" {
                let path = session
                    .work_root
                    .join("cutover-wizard/rollback-recovery.json");
                let mut raw: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                raw.as_object_mut().unwrap().remove("services_restarted");
                crate::safety_io::atomic_write(&path, &serde_json::to_vec(&raw).unwrap()).unwrap();
                session.promote_live_completed = false;
                save_session(&mut session).unwrap();
            }
        } else {
            assert!(run_rollback_with(
                &mut session,
                false,
                true,
                &("apache".into(), "mysql".into()),
                |action, name, _| {
                    if action == "start" && name == failed {
                        Err(MigrateError::Other("injected start failure".into()))
                    } else {
                        Ok(())
                    }
                },
                |_, _| Ok(())
            )
            .is_err());
        }
        let mut loaded = crate::cutover_wizard::load_session(&session.work_root).unwrap();
        assert!(rollback_restart_pending(&loaded).unwrap());
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&session.work_root).is_err());
        assert!(crate::cutover_wizard::start_session(
            session.work_root.clone(),
            session.production_root.clone(),
            "8.2.12".into(),
            session.rollback_root.clone(),
            false
        )
        .is_err());
        let mut calls = Vec::new();
        let result = run_rollback_with(
            &mut loaded,
            false,
            true,
            &("apache".into(), "mysql".into()),
            |action, name, _| {
                calls.push(format!("{action} {name}"));
                Ok(())
            },
            |_, _| panic!("already restored files must not be stopped/swapped again"),
        )
        .unwrap();
        assert!(!result.skipped);
        assert_eq!(calls, ["start mysql", "start apache"]);
        assert!(loaded.production_root.join("old").exists());
        assert!(!rollback_restart_pending(&loaded).unwrap());
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&session.work_root).is_ok());
        std::fs::remove_dir_all(result.report_path.unwrap()).unwrap();
        std::fs::remove_dir_all(&session.production_root).unwrap();
        std::fs::remove_dir_all(&session.work_root).unwrap();
    }
}
