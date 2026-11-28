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
fn export_writes_one_revision_and_preserves_the_session_on_destination_errors() {
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let query = Query::new(opened.page.revision);
    let path = fixture.0.join("export.json");
    let target = viewer
        .export_target(
            &opened.session,
            fixture.selected(),
            &query,
            &path,
            || Ok(()),
        )
        .unwrap();
    assert!(!path.exists());
    let count = viewer
        .export(
            &opened.session,
            fixture.selected(),
            &query,
            ExportFormat::Json,
            &target,
            || Ok(()),
        )
        .unwrap();
    assert_eq!(count, 1);
    let exported: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(exported["revision"], query.revision);
    assert_eq!(exported["entries"].as_array().unwrap().len(), 1);
    assert_eq!(
        viewer
            .export(
                &opened.session,
                fixture.selected(),
                &query,
                ExportFormat::Text,
                &target,
                || Ok(())
            )
            .unwrap_err(),
        ViewerError::Export(ExportError::Destination)
    );
    assert!(viewer
        .query(
            &opened.session,
            fixture.selected(),
            query.clone(),
            || Ok(())
        )
        .is_ok());
    let source = fixture.0.join("install/php/error.log");
    assert_eq!(
        viewer
            .export_target(&opened.session, fixture.selected(), &query, &source, || Ok(
                ()
            ))
            .unwrap_err(),
        ViewerError::Export(ExportError::SourceFile)
    );
    let target = viewer
        .export_target(
            &opened.session,
            fixture.selected(),
            &query,
            &path,
            || Ok(()),
        )
        .unwrap();
    viewer
        .poll(&opened.session, fixture.selected(), || Ok(()))
        .unwrap();
    assert_eq!(
        viewer
            .export(
                &opened.session,
                fixture.selected(),
                &query,
                ExportFormat::Json,
                &target,
                || Ok(())
            )
            .unwrap_err(),
        ViewerError::Query(QueryError::StaleRevision)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap(),
        exported
    );
}

#[test]
fn close_or_job_change_before_export_commit_leaves_the_destination_absent() {
    use std::sync::atomic::AtomicUsize;
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let query = Query::new(opened.page.revision);
    let path = fixture.0.join("export.txt");
    let target = viewer
        .export_target(
            &opened.session,
            fixture.selected(),
            &query,
            &path,
            || Ok(()),
        )
        .unwrap();
    let validations = AtomicUsize::new(0);
    let result = viewer.export(
        &opened.session,
        fixture.selected(),
        &query,
        ExportFormat::Text,
        &target,
        || {
            if validations.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(())
            } else {
                Err(ViewerError::Busy)
            }
        },
    );
    assert_eq!(result.unwrap_err(), ViewerError::Busy);
    assert!(!path.exists());
    assert_eq!(
        viewer
            .export(
                &opened.session,
                fixture.selected(),
                &query,
                ExportFormat::Text,
                &target,
                || Ok(())
            )
            .unwrap_err(),
        ViewerError::StaleSession
    );
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let query = Query::new(opened.page.revision);
    viewer.close(&opened.session);
    assert_eq!(
        viewer
            .export(
                &opened.session,
                fixture.selected(),
                &query,
                ExportFormat::Text,
                &target,
                || Ok(())
            )
            .unwrap_err(),
        ViewerError::StaleSession
    );
    assert!(!path.exists());
}

#[test]
fn filtered_copy_uses_the_current_session_without_advancing_or_reopening_it() {
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let query = Query::new(opened.page.revision);
    let copied = viewer
        .copy_filtered(
            &opened.session,
            fixture.selected(),
            query.clone(),
            || Ok(()),
        )
        .unwrap();
    assert_eq!(copied.entries, 1);
    assert!(copied.text.contains("fixture"));
    assert_eq!(
        viewer
            .query(
                &opened.session,
                fixture.selected(),
                query.clone(),
                || Ok(())
            )
            .unwrap()
            .revision,
        opened.page.revision
    );
    let polled = viewer
        .poll(&opened.session, fixture.selected(), || Ok(()))
        .unwrap();
    assert_eq!(
        viewer
            .copy_filtered(&opened.session, fixture.selected(), query, || Ok(()))
            .unwrap_err(),
        ViewerError::Query(QueryError::StaleRevision)
    );
    let current = Query::new(polled.revision);
    assert!(viewer
        .copy_filtered(&opened.session, fixture.selected(), current.clone(), || Ok(
            ()
        ))
        .is_ok());
    viewer.close(&opened.session);
    assert_eq!(
        viewer
            .copy_filtered(&opened.session, fixture.selected(), current, || Ok(()))
            .unwrap_err(),
        ViewerError::StaleSession
    );
}

#[test]
fn approving_a_discovered_file_preserves_the_session_and_expires_on_replacement() {
    use std::io::Write;
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let path = fixture.0.join("external.log");
    std::fs::write(
        &path,
        "[28-Nov-2026 12:00:00 UTC] PHP Warning: approved original\n",
    )
    .unwrap();
    std::fs::write(
        fixture.0.join("install/php/php.ini"),
        format!("log_errors=On\nerror_log=\"{}\"\n", path.display()),
    )
    .unwrap();
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    assert!(opened.page.entries.is_empty());
    let reference = opened
        .page
        .coverage
        .files
        .iter()
        .find_map(|file| file.approval.clone())
        .unwrap();
    let approved = viewer
        .approve(&opened.session, fixture.selected(), &reference, || Ok(()))
        .unwrap();
    assert_eq!(approved.discovered_files, 1);
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"[28-Nov-2026 12:01:00 UTC] PHP Warning: later approved growth\n")
        .unwrap();
    let poll = viewer
        .poll(&opened.session, fixture.selected(), || Ok(()))
        .unwrap();
    let page = viewer
        .query(
            &opened.session,
            fixture.selected(),
            Query::new(poll.revision),
            || Ok(()),
        )
        .unwrap();
    assert_eq!(page.matching_entries, 2);
    std::fs::rename(&path, path.with_extension("old")).unwrap();
    std::fs::write(
        &path,
        "[28-Nov-2026 12:00:00 UTC] PHP Warning: replacement private\n",
    )
    .unwrap();
    viewer.lock().unwrap().as_mut().unwrap().discovered = Instant::now() - DISCOVERY;
    let poll = viewer
        .poll(&opened.session, fixture.selected(), || Ok(()))
        .unwrap();
    let page = viewer
        .query(
            &opened.session,
            fixture.selected(),
            Query::new(poll.revision),
            || Ok(()),
        )
        .unwrap();
    assert_eq!(page.matching_entries, 2);
    let references: Vec<_> = page
        .coverage
        .files
        .iter()
        .filter_map(|file| file.approval.as_ref())
        .collect();
    assert_eq!(references.len(), 1);
    assert_ne!(references[0], &reference);
    assert_eq!(
        viewer
            .approve(&opened.session, fixture.selected(), &reference, || Ok(()))
            .unwrap_err(),
        ViewerError::Query(QueryError::StaleApproval)
    );
    let poll = viewer
        .approve(
            &opened.session,
            fixture.selected(),
            references[0],
            || Ok(()),
        )
        .unwrap();
    let page = viewer
        .query(
            &opened.session,
            fixture.selected(),
            Query::new(poll.revision),
            || Ok(()),
        )
        .unwrap();
    assert_eq!(page.matching_entries, 3);
    assert!(page
        .coverage
        .files
        .iter()
        .all(|file| file.approval.is_none()));
    assert_eq!(viewer.lock().unwrap().as_ref().unwrap().approvals.len(), 1);
    viewer.close(&opened.session);
    let fresh = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    assert_eq!(fresh.page.matching_entries, 0);
    assert!(fresh
        .page
        .coverage
        .files
        .iter()
        .any(|file| file.approval.is_some()));
}

#[test]
fn replacement_while_reviewing_an_unapproved_file_is_rejected_without_reading() {
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let path = fixture.0.join("external.log");
    std::fs::write(&path, "[28-Nov-2026 12:00:00 UTC] PHP Warning: first\n").unwrap();
    std::fs::write(
        fixture.0.join("install/php/php.ini"),
        format!("log_errors=On\nerror_log=\"{}\"\n", path.display()),
    )
    .unwrap();
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let reference = opened
        .page
        .coverage
        .files
        .iter()
        .find_map(|file| file.approval.clone())
        .unwrap();
    std::fs::rename(&path, path.with_extension("old")).unwrap();
    std::fs::write(&path, "[28-Nov-2026 12:00:00 UTC] PHP Warning: changed\n").unwrap();
    assert_eq!(
        viewer
            .approve(&opened.session, fixture.selected(), &reference, || Ok(()))
            .unwrap_err(),
        ViewerError::Query(QueryError::StaleApproval)
    );
    assert!(viewer
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .approvals
        .is_empty());
    let poll = viewer
        .poll(&opened.session, fixture.selected(), || Ok(()))
        .unwrap();
    let page = viewer
        .query(
            &opened.session,
            fixture.selected(),
            Query::new(poll.revision),
            || Ok(()),
        )
        .unwrap();
    assert!(page.entries.is_empty());
    assert_ne!(
        page.coverage
            .files
            .iter()
            .find_map(|file| file.approval.as_ref())
            .unwrap(),
        &reference
    );
}

#[test]
fn approval_limits_and_expired_or_changed_sessions_do_not_read_a_pending_file() {
    use xampp_toolbox::log_viewer::files::Candidate;
    let fixture = Fixture::new();
    let viewer = Viewer::default();
    let path = fixture.0.join("external.log");
    std::fs::write(
        &path,
        "[28-Nov-2026 12:00:00 UTC] PHP Warning: pending private\n",
    )
    .unwrap();
    std::fs::write(
        fixture.0.join("install/php/php.ini"),
        format!("log_errors=On\nerror_log=\"{}\"\n", path.display()),
    )
    .unwrap();
    let opened = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let reference = opened
        .page
        .coverage
        .files
        .iter()
        .find_map(|file| file.approval.clone())
        .unwrap();
    {
        let mut guard = viewer.lock().unwrap();
        let session = guard.as_mut().unwrap();
        for index in 0..APPROVALS {
            let dummy = fixture.0.join(format!("allowed-{index}.log"));
            std::fs::write(&dummy, "").unwrap();
            session.approvals.push(AuthorizedFile::approve_external(
                &Candidate::inspect(&dummy).unwrap(),
            ));
        }
    }
    assert_eq!(
        viewer
            .approve(&opened.session, fixture.selected(), &reference, || Ok(()))
            .unwrap_err(),
        ViewerError::Query(QueryError::ApprovalLimit)
    );
    assert_eq!(
        viewer.lock().unwrap().as_ref().unwrap().approvals.len(),
        APPROVALS
    );
    assert_eq!(
        viewer
            .query(
                &opened.session,
                fixture.selected(),
                Query::new(opened.page.revision),
                || Ok(())
            )
            .unwrap()
            .matching_entries,
        0
    );
    viewer.close(&opened.session);
    let fresh = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    assert_eq!(
        viewer
            .approve(&fresh.session, fixture.selected(), &reference, || Ok(()))
            .unwrap_err(),
        ViewerError::Query(QueryError::StaleApproval)
    );
    let fresh_ref = fresh
        .page
        .coverage
        .files
        .iter()
        .find_map(|file| file.approval.as_ref())
        .unwrap();
    let mut changed = fixture.selected();
    changed.work.push("different");
    assert_eq!(
        viewer
            .approve(&fresh.session, changed, fresh_ref, || Ok(()))
            .unwrap_err(),
        ViewerError::StaleRoots
    );
    let fresh = viewer
        .open(fixture.selected(), Selection::All, || Ok(()))
        .unwrap();
    let fresh_ref = fresh
        .page
        .coverage
        .files
        .iter()
        .find_map(|file| file.approval.as_ref())
        .unwrap();
    viewer.lock().unwrap().as_mut().unwrap().touched = Instant::now() - IDLE;
    assert_eq!(
        viewer
            .approve(&fresh.session, fixture.selected(), fresh_ref, || Ok(()))
            .unwrap_err(),
        ViewerError::Expired
    );
    assert!(viewer.lock().unwrap().is_none());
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
