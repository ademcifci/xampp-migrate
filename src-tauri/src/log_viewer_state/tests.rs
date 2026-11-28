use super::*;
use std::sync::{atomic::AtomicBool, Barrier};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".local-work")
            .join(format!(
                "xt-viewer-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        std::fs::create_dir_all(path.join("install/php")).unwrap();
        std::fs::create_dir_all(path.join("work")).unwrap();
        let log = path.join("install/php/error.log");
        std::fs::write(&log, "[28-Nov-2026 12:00:00 UTC] PHP Warning: fixture\n").unwrap();
        std::fs::write(
            path.join("install/php/php.ini"),
            format!("log_errors=On\nerror_log=\"{}\"\n", log.display()),
        )
        .unwrap();
        Self(path)
    }
    fn selected(&self) -> SelectedRoots {
        SelectedRoots {
            install: self.0.join("install"),
            work: self.0.join("work"),
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn periodic_discovery_joins_new_files_without_replacing_the_desktop_session() {
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let original = opened.page.entries[0].id.clone();
    std::fs::create_dir_all(fixture.0.join("work/logs")).unwrap();
    std::fs::write(fixture.0.join("work/logs/session-20261128T010203.000Z-1.jsonl"), "{\"time\":\"2026-11-28T12:00:00Z\",\"event\":\"job_failed\",\"message\":\"new session log\"}\n").unwrap();
    assert_eq!(
        viewer
            .poll(&opened.session, fixture.selected(), || Ok(()))
            .unwrap()
            .discovered_files,
        0
    );
    viewer.lock().unwrap().as_mut().unwrap().discovered = Instant::now() - DISCOVERY;
    let poll = viewer
        .poll(&opened.session, fixture.selected(), || Ok(()))
        .unwrap();
    assert_eq!(poll.discovered_files, 1);
    let page = viewer
        .query(
            &opened.session,
            fixture.selected(),
            Query::new(poll.revision),
            || Ok(()),
        )
        .unwrap();
    assert_eq!(page.matching_entries, 2);
    assert!(page.entries.iter().any(|entry| entry.id == original));
}

#[test]
fn replacement_and_idempotent_close_cannot_close_a_newer_session() {
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let first = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let old_budget = viewer.lock().unwrap().as_ref().unwrap().budget.clone();
    assert_eq!(old_budget.live_handles(), 1);
    let second = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    assert_eq!(old_budget.live_handles(), 0);
    assert!(!viewer.close(&first.session));
    assert_eq!(
        viewer
            .query(
                &first.session,
                fixture.selected(),
                Query::new(first.page.revision),
                || Ok(())
            )
            .unwrap_err(),
        ViewerError::StaleSession
    );
    assert!(viewer
        .query(
            &second.session,
            fixture.selected(),
            Query::new(second.page.revision),
            || Ok(())
        )
        .is_ok());
    assert!(viewer.close(&second.session));
    assert!(!viewer.close(&second.session));
    assert!(viewer.lock().unwrap().is_none());
}

#[test]
fn expiry_discards_handles_and_requires_a_fresh_capture() {
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let budget = {
        let mut guard = viewer.lock().unwrap();
        let session = guard.as_mut().unwrap();
        let budget = session.budget.clone();
        let expired_at = session.touched + IDLE;
        viewer.expire_locked(&mut guard, expired_at);
        budget
    };
    assert_eq!(budget.live_handles(), 0);
    assert_eq!(
        viewer
            .poll(&opened.session, fixture.selected(), || Ok(()))
            .unwrap_err(),
        ViewerError::Expired
    );
    assert!(viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .is_ok());
}

#[test]
fn each_selected_folder_change_discards_the_old_session() {
    let fixture = Fixture::new();
    for install in [true, false] {
        let viewer = Viewer::default();
        let opened = viewer
            .open(fixture.selected(), Selection::All, || Ok(()))
            .unwrap();
        let budget = viewer.lock().unwrap().as_ref().unwrap().budget.clone();
        let mut changed = fixture.selected();
        if install {
            changed.install.push("different");
        } else {
            changed.work.push("different");
        }
        assert_eq!(
            viewer
                .poll(&opened.session, changed, || Ok(()))
                .unwrap_err(),
            ViewerError::StaleRoots
        );
        assert_eq!(budget.live_handles(), 0);
    }
}

#[test]
fn stale_revisions_are_retryable_and_do_not_discard_the_session() {
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let poll = viewer
        .poll(&opened.session, fixture.selected(), || Ok(()))
        .unwrap();
    assert_eq!(
        viewer
            .query(
                &opened.session,
                fixture.selected(),
                Query::new(opened.page.revision),
                || Ok(())
            )
            .unwrap_err(),
        ViewerError::Query(QueryError::StaleRevision)
    );
    assert!(viewer
        .query(
            &opened.session,
            fixture.selected(),
            Query::new(poll.revision),
            || Ok(())
        )
        .is_ok());
}

#[test]
fn overlapping_reads_are_busy_and_cancellation_discards_inflight_results() {
    let fixture = Fixture::new();
    let viewer = Arc::new(Viewer::default());
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let entered = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    let worker = {
        let viewer = viewer.clone();
        let entered = entered.clone();
        let resume = resume.clone();
        let selected = fixture.selected();
        let session = opened.session.clone();
        std::thread::spawn(move || {
            viewer.query(&session, selected, Query::new(opened.page.revision), || {
                entered.wait();
                resume.wait();
                Ok(())
            })
        })
    };
    entered.wait();
    assert_eq!(
        viewer
            .poll(&opened.session, fixture.selected(), || Ok(()))
            .unwrap_err(),
        ViewerError::Busy
    );
    assert!(matches!(
        viewer.open(fixture.selected(), Selection::All, || Ok(())),
        Err(ViewerError::Busy)
    ));
    resume.wait();
    assert_eq!(
        worker.join().unwrap().unwrap_err(),
        ViewerError::StaleSession
    );
    assert!(viewer.lock().unwrap().is_none());
}

#[test]
fn ipc_selection_and_query_filters_use_the_shared_dataset() {
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let selection = serde_json::from_value(serde_json::json!({"source":"php-error"})).unwrap();
    let opened = viewer
        .open(fixture.selected(), selection, || Ok(()))
        .unwrap();
    let query = serde_json::from_value(serde_json::json!({
        "revision":opened.page.revision,"source":"php-error","level":"problems","time":"all","text":"fixture","offset":0
    })).unwrap();
    let page = viewer
        .query(&opened.session, fixture.selected(), query, || Ok(()))
        .unwrap();
    assert_eq!(page.matching_entries, 1);
    assert_eq!(
        page.entries[0].severity,
        xampp_toolbox::log_viewer::records::Severity::Warning
    );
    assert!(
        serde_json::from_value::<Selection>(serde_json::json!({"source":"../private.log"}))
            .is_err()
    );
}

#[test]
fn validation_after_work_rejects_a_job_that_started_during_the_read() {
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    for stale_query in [false, true] {
        let opened = viewer
            .open(fixture.selected(), Selection::All, || Ok(()))
            .unwrap();
        let second_check = AtomicBool::new(false);
        assert_eq!(
            viewer
                .query(
                    &opened.session,
                    fixture.selected(),
                    Query::new(if stale_query { 0 } else { opened.page.revision }),
                    || {
                        if second_check.swap(true, Ordering::AcqRel) {
                            Err(ViewerError::Busy)
                        } else {
                            Ok(())
                        }
                    }
                )
                .unwrap_err(),
            ViewerError::Busy
        );
        assert!(viewer.lock().unwrap().is_none());
    }
}

#[test]
fn a_reserved_job_closes_the_viewer_without_reserving_a_slot_for_reads() {
    let fixture = Fixture::new();
    let state = crate::state::AppState {
        logs: Default::default(),
        settings: Mutex::new(crate::state::AppSettings::default()),
        authorization: Mutex::new(None),
        validated_autopilot_production: Mutex::new(None),
        current_job: Mutex::new(None),
    };
    state
        .logs
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    assert!(state.lock_current_job().is_none());
    crate::commands::with_job_reserved(&state, || {
        assert!(state.logs.lock().unwrap().is_none());
        assert!(state.lock_current_job().is_some());
        Ok(())
    })
    .unwrap();
    assert!(state.lock_current_job().is_none());
}

#[test]
fn poison_and_invalid_identifiers_do_not_keep_or_disclose_a_session() {
    let fixture = Fixture::new();
    let viewer = Arc::new(Viewer::default());
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let budget = viewer.lock().unwrap().as_ref().unwrap().budget.clone();
    let worker = viewer.clone();
    assert!(std::thread::spawn(move || {
        let _guard = worker.inner.lock().unwrap();
        panic!("exercise poisoned request");
    })
    .join()
    .is_err());
    assert!(viewer.lock().unwrap().is_none());
    assert_eq!(budget.live_handles(), 0);
    for id in [
        "",
        "0000000000000000",
        "../error.log",
        "ffffffffffffffffffff",
    ] {
        assert!(!viewer.close(id));
    }
    assert_eq!(
        viewer
            .poll(&opened.session, fixture.selected(), || Ok(()))
            .unwrap_err(),
        ViewerError::StaleSession
    );
    assert_eq!(
        serde_json::to_value(ViewerError::Query(QueryError::StaleRevision)).unwrap(),
        serde_json::json!({"code":"query", "detail":"stale_revision"})
    );
}
