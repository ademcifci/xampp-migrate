use super::*;
use std::io::Write;

fn event(message: &str) -> String {
    format!("{{\"time\":\"2026-11-28T12:00:00Z\",\"event\":\"job_failed\",\"message\":\"{message}\",\"unknown\":\"private-field\"}}\n")
}
fn session(index: usize) -> String {
    format!("work/logs/session-20261128T010203.000Z-{index:04}.jsonl")
}

#[test]
fn new_juli_date_keeps_existing_entries_and_pending_continuations() {
    let f = Fixture::new();
    f.write("install/tomcat/conf/logging.properties", "handlers=1catalina.org.apache.juli.AsyncFileHandler\n1catalina.org.apache.juli.AsyncFileHandler.directory=${catalina.base}/logs\n1catalina.org.apache.juli.AsyncFileHandler.prefix=catalina.\n");
    let old = f.write(
        "install/tomcat/logs/catalina.2026-11-27.log",
        "27-Nov-2026 12:00:00.000 WARNING [main] old fixture\n",
    );
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(
        &roots,
        &sources::discover(&roots),
        Selection::Source(SourceId::TomcatCatalina),
        &[],
    );
    let original = live.snapshot().entries[0].id.clone();
    std::fs::OpenOptions::new()
        .append(true)
        .open(old)
        .unwrap()
        .write_all(b"\tat fixture.Class.method(Class.java:1)\n")
        .unwrap();
    f.write(
        "install/tomcat/logs/catalina.2026-11-28.log",
        "28-Nov-2026 12:00:00.000 SEVERE [main] new fixture\n",
    );
    let poll = live.poll_with_discovery(&roots, &[]).unwrap();
    assert_eq!(poll.discovered_files, 1);
    assert_eq!(live.snapshot().entries.len(), 2);
    assert!(live
        .snapshot()
        .entries
        .iter()
        .any(|entry| entry.id == original && entry.message.contains("Class.java:1")));
    for _ in 0..3 {
        assert_eq!(
            live.poll_with_discovery(&roots, &[])
                .unwrap()
                .discovered_files,
            0
        );
    }
    assert_eq!(live.snapshot().entries.len(), 2);
    assert_eq!(live.live_handles(), 2);
}

#[test]
fn discovery_starts_large_new_files_at_the_beginning_and_catches_up() {
    let f = Fixture::new();
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(
        &roots,
        &sources::discover(&roots),
        Selection::Source(SourceId::Toolbox),
        &[],
    );
    f.write(&session(1), &event("large fixture").repeat(25_000));
    let first = live.poll_with_discovery(&roots, &[]).unwrap();
    assert_eq!(first.discovered_files, 1);
    assert!(first.catching_up);
    let report = live
        .snapshot()
        .coverage
        .files
        .iter()
        .find(|report| report.following)
        .unwrap();
    assert_eq!(report.scan.as_ref().unwrap().start_offset, 0);
    assert!(!report
        .scan
        .as_ref()
        .unwrap()
        .gaps
        .contains(&reader::Gap::TailLimit));
    let second = live.poll_with_discovery(&roots, &[]).unwrap();
    assert_eq!(second.discovered_files, 0);
    assert!(!second.catching_up);
    assert_eq!(live.snapshot().entries.len(), ENTRIES);
    assert!(live.snapshot().coverage.evicted_entries > 0);
    assert_eq!(
        live.snapshot()
            .entries
            .iter()
            .map(|entry| &entry.id)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        ENTRIES
    );
}

#[test]
fn new_file_reads_share_the_same_poll_input_budget_as_growth() {
    let f = Fixture::new();
    let paths: Vec<_> = (0..8).map(|index| f.write(&session(index), "")).collect();
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(
        &roots,
        &sources::discover(&roots),
        Selection::Source(SourceId::Toolbox),
        &[],
    );
    for path in paths {
        std::fs::write(path, vec![b'x'; reader::TAIL_BYTES as usize + 100]).unwrap();
    }
    f.write(&session(99), &event("new bounded file"));
    let first = live.poll_with_discovery(&roots, &[]).unwrap();
    assert_eq!(first.bytes_read, INPUT_BYTES);
    assert_eq!(first.discovered_files, 0);
    assert!(first.catching_up);
    let second = live.poll_with_discovery(&roots, &[]).unwrap();
    assert!(second.bytes_read <= INPUT_BYTES);
    assert_eq!(second.discovered_files, 1);
    assert!(live
        .snapshot()
        .entries
        .iter()
        .any(|entry| entry.message == "new bounded file"));
}

#[test]
fn newer_files_retire_drained_old_cursors_with_an_explicit_gap() {
    let f = Fixture::new();
    for index in 0..16 {
        f.write(&session(index), &event(&format!("file {index}")));
    }
    let old = f.0.join(session(0));
    std::fs::OpenOptions::new()
        .append(true)
        .open(&old)
        .unwrap()
        .write_all(b"{\"private\":\"never-publish-partial")
        .unwrap();
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(
        &roots,
        &sources::discover(&roots),
        Selection::Source(SourceId::Toolbox),
        &[],
    );
    f.write(&session(99), &event("newest file"));
    assert_eq!(
        live.poll_with_discovery(&roots, &[])
            .unwrap()
            .discovered_files,
        1
    );
    assert_eq!(live.live_handles(), 16);
    assert!(live.pending_bytes() <= 2 * 1024 * 1024);
    let retired = live
        .snapshot()
        .coverage
        .files
        .iter()
        .find(|report| report.path.as_ref() == Some(&old))
        .unwrap();
    assert!(!retired.following);
    assert!(retired
        .scan
        .as_ref()
        .unwrap()
        .gaps
        .contains(&reader::Gap::FollowStopped));
    assert!(retired
        .scan
        .as_ref()
        .unwrap()
        .gaps
        .contains(&reader::Gap::IncompleteRecord));
    let count = live.snapshot().entries.len();
    std::fs::OpenOptions::new()
        .append(true)
        .open(old)
        .unwrap()
        .write_all(event("late retired write").as_bytes())
        .unwrap();
    assert_eq!(
        live.poll_with_discovery(&roots, &[])
            .unwrap()
            .discovered_files,
        0
    );
    assert_eq!(live.snapshot().entries.len(), count);
    assert!(!live
        .snapshot()
        .entries
        .iter()
        .any(|entry| entry.message.contains("never-publish-partial")
            || entry.message.contains("late retired write")));
}

#[test]
fn a_previously_missing_configured_file_is_added_to_the_same_dataset() {
    let f = Fixture::new();
    let path = f.0.join("install/php/error.log");
    f.write(
        "install/php/php.ini",
        &format!("log_errors=On\nerror_log=\"{}\"\n", path.display()),
    );
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(
        &roots,
        &sources::discover(&roots),
        Selection::Source(SourceId::PhpError),
        &[],
    );
    assert_eq!(
        live.snapshot()
            .coverage
            .sources
            .iter()
            .find(|source| source.selected)
            .unwrap()
            .status,
        Status::Missing
    );
    std::fs::write(path, "[28-Nov-2026 12:00:00 UTC] PHP Warning: appeared\n").unwrap();
    assert_eq!(
        live.poll_with_discovery(&roots, &[])
            .unwrap()
            .discovered_files,
        1
    );
    assert_eq!(live.snapshot().entries.len(), 1);
    assert_eq!(live.snapshot().coverage.files.len(), 1);
    assert_eq!(
        live.snapshot()
            .coverage
            .sources
            .iter()
            .find(|source| source.selected)
            .unwrap()
            .status,
        Status::Available
    );
}

#[test]
fn new_hard_link_aliases_share_a_cursor_without_reclassifying_old_entries() {
    let f = Fixture::new();
    let path = f.write(&session(1), &event("original"));
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(&roots, &sources::discover(&roots), Selection::All, &[]);
    let alias = f.0.join("install/php/error.log");
    std::fs::create_dir_all(alias.parent().unwrap()).unwrap();
    std::fs::hard_link(&path, &alias).unwrap();
    f.write(
        "install/php/php.ini",
        &format!("log_errors=On\nerror_log=\"{}\"\n", alias.display()),
    );
    assert_eq!(
        live.poll_with_discovery(&roots, &[])
            .unwrap()
            .discovered_files,
        0
    );
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(event("after alias").as_bytes())
        .unwrap();
    live.poll(&roots, &[]).unwrap();
    let mut query = Query::new(live.snapshot().revision());
    query.source = Some(SourceId::PhpError);
    assert_eq!(
        live.snapshot()
            .query(&roots, &query)
            .unwrap()
            .matching_entries,
        1
    );
    assert_eq!(live.snapshot().entries.len(), 2);
    assert_eq!(live.live_handles(), 1);
    assert!(!live
        .snapshot()
        .entries
        .iter()
        .any(|entry| entry.message.contains("private-field")));
}

#[test]
fn numbered_rotations_are_not_reopened_or_counted_twice() {
    let f = Fixture::new();
    let path = f.write(&session(1), &event("old generation"));
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(&roots, &sources::discover(&roots), Selection::All, &[]);
    std::fs::rename(&path, path.with_extension("jsonl.1")).unwrap();
    std::fs::write(&path, event("replacement generation")).unwrap();
    for _ in 0..3 {
        assert_eq!(
            live.poll_with_discovery(&roots, &[])
                .unwrap()
                .discovered_files,
            0
        );
    }
    assert_eq!(live.snapshot().entries.len(), 2);
    assert_eq!(live.live_handles(), 1);
}

#[test]
fn external_dated_siblings_need_their_own_exact_approval() {
    let f = Fixture::new();
    let directory = f.0.join("external");
    f.write("install/tomcat/conf/logging.properties", &format!("handlers=1catalina.org.apache.juli.AsyncFileHandler\n1catalina.org.apache.juli.AsyncFileHandler.directory={}\n1catalina.org.apache.juli.AsyncFileHandler.prefix=catalina.\n", directory.to_string_lossy().replace('\\', "/")));
    let old = f.write(
        "external/catalina.2026-11-27.log",
        "27-Nov-2026 12:00:00.000 WARNING [main] original\n",
    );
    let roots = f.roots();
    let approval = AuthorizedFile::approve_external(&Candidate::inspect(&old).unwrap());
    let mut live = LiveSnapshot::capture(
        &roots,
        &sources::discover(&roots),
        Selection::Source(SourceId::TomcatCatalina),
        &[approval],
    );
    let next = f.write(
        "external/catalina.2026-11-28.log",
        "28-Nov-2026 12:00:00.000 SEVERE [main] new external\n",
    );
    assert_eq!(live.snapshot().entries.len(), 1);
    assert_eq!(
        live.poll_with_discovery(&roots, &[])
            .unwrap()
            .discovered_files,
        0
    );
    assert_eq!(live.snapshot().entries.len(), 1);
    assert!(live
        .snapshot()
        .coverage
        .files
        .iter()
        .any(|file| file.path.as_ref() == Some(&next) && file.status == Status::ApprovalRequired));
    let approval = AuthorizedFile::approve_external(&Candidate::inspect(&next).unwrap());
    assert_eq!(
        live.poll_with_discovery(&roots, &[approval])
            .unwrap()
            .discovered_files,
        1
    );
    assert_eq!(live.snapshot().entries.len(), 2);
}

#[test]
fn temporary_handle_pressure_does_not_retire_a_still_live_generation() {
    use crate::log_viewer::files::HandleBudget;
    let f = Fixture::new();
    f.write(&session(1), &event("original"));
    let filler = f.write("install/filler.log", "");
    let roots = f.roots();
    let budget = HandleBudget::default();
    let mut live = budget.run(|| {
        LiveSnapshot::capture(
            &roots,
            &sources::discover(&roots),
            Selection::Source(SourceId::Toolbox),
            &[],
        )
    });
    let allowed = roots
        .authorize(&Candidate::inspect(&filler).unwrap())
        .unwrap();
    let held = budget.run(|| {
        let mut held = Vec::new();
        while let Ok(file) = allowed.open() {
            held.push(file);
        }
        held
    });
    live.poll_with_discovery(&roots, &[]).unwrap();
    assert!(live
        .snapshot()
        .coverage
        .files
        .iter()
        .any(|file| file.following));
    drop(held);
    f.write(&session(2), &event("after handle pressure"));
    assert_eq!(
        live.poll_with_discovery(&roots, &[])
            .unwrap()
            .discovered_files,
        1
    );
    assert_eq!(live.live_handles(), 2);
}

#[test]
fn discovery_history_and_metadata_stay_bounded_without_forgetting_retained_events() {
    let f = Fixture::new();
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(
        &roots,
        &sources::discover(&roots),
        Selection::Source(SourceId::Toolbox),
        &[],
    );
    let mut previous = None;
    for index in 0..=320 {
        let path = f.write(&session(index), &event("bounded history"));
        if index == 0 {
            std::fs::hard_link(&path, f.0.join("original.backup")).unwrap();
        }
        if let Some(previous) = previous.take() {
            std::fs::remove_file(previous).unwrap();
        }
        previous = Some(path);
        assert_eq!(
            live.poll_with_discovery(&roots, &[])
                .unwrap()
                .discovered_files,
            1
        );
        assert_eq!(live.snapshot().coverage.files.len(), 1);
    }
    assert_eq!(live.snapshot().entries.len(), 321);
    assert!(live
        .snapshot()
        .coverage
        .limits
        .contains(&Limit::DiscoveryHistory));
    std::fs::hard_link(f.0.join("original.backup"), f.0.join(session(0))).unwrap();
    assert_eq!(
        live.poll_with_discovery(&roots, &[])
            .unwrap()
            .discovered_files,
        0
    );
    assert_eq!(live.snapshot().entries.len(), 321);
    assert_eq!(live.live_handles(), 1);
}
