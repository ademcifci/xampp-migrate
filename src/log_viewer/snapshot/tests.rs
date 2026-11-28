use super::super::{files::Candidate, records::TimeBasis, sources};
use super::*;
mod approvals;
mod copy;
mod discovery;
mod export;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let dir = std::env::current_dir()
            .unwrap()
            .join(".local-work")
            .join(format!("xt-snapshot-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(dir.join("install")).unwrap();
        std::fs::create_dir_all(dir.join("work")).unwrap();
        Self(dir)
    }
    fn roots(&self) -> Roots {
        Roots::new(&self.0.join("install"), &self.0.join("work")).unwrap()
    }
    fn write(&self, path: &str, text: &str) -> PathBuf {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }
    fn apache(&self, errors: &str, access: &str, shared_php: bool) -> Vec<Source> {
        let error = self.write("install/apache/logs/error.log", errors);
        self.write("install/apache/logs/access.log", access);
        self.write(
            "install/apache/conf/httpd.conf",
            &format!(
                "ServerRoot \"{}\"\nErrorLog logs/error.log\nCustomLog logs/access.log combined\n",
                self.0.join("install/apache").display()
            ),
        );
        if shared_php {
            self.write(
                "install/php/php.ini",
                &format!("log_errors=On\nerror_log=\"{}\"\n", error.display()),
            );
        }
        sources::discover(&self.roots())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn server_scope_includes_related_streams_and_keeps_access_opt_in() {
    let f = Fixture::new();
    f.apache(
        "[Sat Nov 28 12:00:00 2026] [core:error] apache\n",
        "access fixture\n",
        false,
    );
    let php = f.write(
        "install/php/error.log",
        "[28-Nov-2026 12:00:00 UTC] PHP Warning: php\n",
    );
    f.write(
        "install/php/php.ini",
        &format!("log_errors=On\nerror_log=\"{}\"\n", php.display()),
    );
    let roots = f.roots();
    let selection: Selection = serde_json::from_str(r#"{"server":"apache"}"#).unwrap();
    let snapshot = Snapshot::capture(&roots, &sources::discover(&roots), selection, &[]);
    assert_eq!(snapshot.coverage.retained_entries, 2);
    let selected: Vec<_> = snapshot
        .coverage
        .sources
        .iter()
        .filter(|source| source.selected)
        .map(|source| source.source)
        .collect();
    assert_eq!(selected, [SourceId::ApacheError, SourceId::PhpError]);
    assert!(serde_json::from_str::<Selection>(r#"{"server":"unknown"}"#).is_err());
    assert_eq!(
        serde_json::to_value(TimeFilter::Last24Hours).unwrap(),
        "last24_hours"
    );
    assert_eq!(
        serde_json::to_value(TimeFilter::Last7Days).unwrap(),
        "last7_days"
    );
}

#[test]
fn live_updates_replace_continuations_and_invalidate_previous_queries() {
    use std::io::Write;
    let f = Fixture::new();
    let warning = format!(
        "[{}] PHP Warning: fixture\n",
        (Utc::now() - Duration::minutes(2)).format("%d-%b-%Y %H:%M:%S UTC")
    );
    let path = f.write("install/php/error.log", &warning);
    f.write(
        "install/php/php.ini",
        &format!("log_errors=On\nerror_log=\"{}\"\n", path.display()),
    );
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(&roots, &sources::discover(&roots), Selection::All, &[]);
    let old_query = Query::new(live.snapshot().revision());
    let original = live.snapshot().query(&roots, &old_query).unwrap();
    assert_eq!(original.matching_entries, 1);
    assert_eq!(live.live_handles(), 1);
    let id = original.entries[0].id.clone();
    let mut writer = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    writeln!(writer, "  Stack trace:").unwrap();
    writeln!(writer, "  #0 fixture.php(5): fixture()").unwrap();
    let polled = live.poll(&roots, &[]).unwrap();
    assert!(polled.bytes_read > 0);
    assert_eq!(
        live.snapshot().query(&roots, &old_query).unwrap_err(),
        QueryError::StaleRevision
    );
    let page = live
        .snapshot()
        .query(&roots, &Query::new(polled.revision))
        .unwrap();
    assert_eq!(page.matching_entries, 1);
    assert_eq!(page.entries[0].id, id);
    assert!(page.entries[0].message.contains("fixture.php"));
    writeln!(
        writer,
        "[{}] PHP Fatal error: another",
        (Utc::now() - Duration::minutes(1)).format("%d-%b-%Y %H:%M:%S UTC")
    )
    .unwrap();
    live.poll(&roots, &[]).unwrap();
    let page = live
        .snapshot()
        .query(&roots, &Query::new(live.snapshot().revision()))
        .unwrap();
    assert_eq!(page.matching_entries, 2);
    assert_eq!(page.coverage.retained_entries, 2);
    assert_eq!(page.counts.warnings_7d, 1);
    assert_eq!(page.counts.errors_7d, 1);
}

#[test]
fn live_rotation_keeps_alias_filters_and_records_generation_gaps() {
    let f = Fixture::new();
    let catalog = f.apache(
        "[28-Nov-2026 12:00:00 UTC] PHP Warning: original\n",
        "",
        true,
    );
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(&roots, &catalog, Selection::All, &[]);
    let path = f.0.join("install/apache/logs/error.log");
    std::fs::rename(&path, path.with_extension("old")).unwrap();
    std::fs::write(
        &path,
        "[Sat Nov 28 12:01:00 2026] [core:error] replacement\n",
    )
    .unwrap();
    live.poll(&roots, &[]).unwrap();
    let mut query = Query::new(live.snapshot().revision());
    query.source = Some(SourceId::PhpError);
    let page = live.snapshot().query(&roots, &query).unwrap();
    assert_eq!(page.matching_entries, 2);
    assert!(page
        .entries
        .iter()
        .all(|entry| entry.aliases == [SourceId::ApacheError, SourceId::PhpError]));
    assert!(page.coverage.files.iter().any(|report| report
        .scan
        .as_ref()
        .is_some_and(|scan| scan.gaps.contains(&reader::Gap::GenerationBoundary))));
    assert_eq!(live.live_handles(), 1);
}

#[test]
fn changing_roots_releases_all_live_handles_and_refuses_the_poll() {
    let f = Fixture::new();
    let catalog = f.apache(
        "[Sat Nov 28 12:00:00 2026] [core:error] original\n",
        "",
        false,
    );
    let roots = f.roots();
    let request_budget = super::super::files::HandleBudget::default();
    let mut live =
        request_budget.run(|| LiveSnapshot::capture(&roots, &catalog, Selection::All, &[]));
    assert_eq!(live.live_handles(), 1);
    assert_eq!(request_budget.live_handles(), 1);
    let other = Fixture::new();
    assert_eq!(
        live.poll(&other.roots(), &[]).unwrap_err(),
        QueryError::StaleRoots
    );
    assert_eq!(live.live_handles(), 0);
    assert_eq!(request_budget.live_handles(), 0);
    assert_eq!(live.pending_bytes(), 0);
}

#[test]
fn live_cursor_cap_keeps_other_files_in_the_initial_snapshot() {
    let f = Fixture::new();
    for i in 0..20 {
        f.write(&format!("work/logs/session-20261128T010203.000Z-{i}.jsonl"),
            &format!("{{\"time\":\"2026-11-28T12:00:00Z\",\"event\":\"job_failed\",\"message\":\"file {i}\"}}\n"));
    }
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(&roots, &sources::discover(&roots), Selection::All, &[]);
    assert_eq!(live.live_handles(), 16);
    assert_eq!(live.snapshot().coverage.retained_entries, 20);
    assert_eq!(
        live.snapshot()
            .coverage
            .files
            .iter()
            .filter(|report| report.following)
            .count(),
        16
    );
    assert!(live
        .snapshot()
        .coverage
        .limits
        .contains(&Limit::FollowCursors));
    assert_eq!(live.poll(&roots, &[]).unwrap().polled_files, 16);
    assert!(live.pending_bytes() < 2 * 1024 * 1024);
}

#[test]
fn live_poll_shares_input_budget_and_resumes_with_the_next_file() {
    let f = Fixture::new();
    let mut paths = Vec::new();
    for i in 0..16 {
        paths.push(f.write(
            &format!("work/logs/session-20261128T010203.000Z-{i}.jsonl"),
            "",
        ));
    }
    let roots = f.roots();
    let mut live = LiveSnapshot::capture(&roots, &sources::discover(&roots), Selection::All, &[]);
    for path in paths {
        std::fs::write(path, vec![b'x'; reader::TAIL_BYTES as usize + 100]).unwrap();
    }
    let first = live.poll(&roots, &[]).unwrap();
    assert_eq!(first.bytes_read, INPUT_BYTES);
    assert_eq!(first.polled_files, 8);
    assert!(first.catching_up);
    let second = live.poll(&roots, &[]).unwrap();
    assert_eq!(second.bytes_read, INPUT_BYTES);
    assert_eq!(second.polled_files, 8);
    assert!(live
        .snapshot()
        .coverage
        .files
        .iter()
        .filter(|report| report.source == SourceId::Toolbox)
        .all(|report| report.scan.as_ref().unwrap().bytes_scanned > 0));
    assert!(live.pending_bytes() <= 2 * 1024 * 1024);
    assert_eq!(live.live_handles(), 16);
}

#[test]
fn late_replacements_do_not_restore_entries_evicted_by_live_retention() {
    let f = Fixture::new();
    let roots = f.roots();
    let mut snapshot = Snapshot::empty(&roots);
    for i in 0..=ENTRIES {
        snapshot.retain(entry(i, Some(Utc::now()), Severity::Warning, "fixture"));
    }
    let retained = snapshot.entries.front().unwrap().id.clone();
    let bytes = snapshot.coverage.retained_bytes;
    snapshot.apply(
        reader::Delta::Replace(entry(0, Some(Utc::now()), Severity::Error, "evicted")),
        &[SourceId::PhpError],
    );
    assert_eq!(snapshot.entries.len(), ENTRIES);
    assert_eq!(snapshot.entries.front().unwrap().id, retained);
    assert_eq!(snapshot.coverage.retained_bytes, bytes);
}

#[test]
fn shared_files_count_once_keep_aliases_and_access_is_opt_in() {
    let f = Fixture::new();
    let catalog = f.apache(
        "[Sat Nov 28 12:00:00 2026] [core:error] example\n",
        "127.0.0.1 - user [28/Nov/2026:12:00:00 +1100] \"GET / HTTP/1.1\" 500 2\n",
        true,
    );
    let roots = f.roots();
    let snapshot = Snapshot::capture(&roots, &catalog, Selection::All, &[]);
    assert_eq!(snapshot.coverage.scanned_files, 1);
    assert_eq!(snapshot.entries.len(), 1);
    assert!(snapshot
        .coverage
        .files
        .iter()
        .any(|file| file.aliases == [SourceId::ApacheError, SourceId::PhpError]));
    let mut query = Query::new(snapshot.revision());
    query.source = Some(SourceId::PhpError);
    assert_eq!(snapshot.query(&roots, &query).unwrap().entries.len(), 1);
    query.source = Some(SourceId::ApacheAccess);
    assert_eq!(
        snapshot.query(&roots, &query).unwrap_err(),
        QueryError::SourceNotCaptured
    );
    let access = Snapshot::capture(
        &roots,
        &catalog,
        Selection::Source(SourceId::ApacheAccess),
        &[],
    );
    assert_eq!(access.entries.len(), 1);
    assert_eq!(access.entries[0].severity, Severity::Error);
}

#[test]
fn external_approval_is_bound_to_the_discovered_file_and_identity() {
    let f = Fixture::new();
    let path = f.write(
        "outside.log",
        "[28-Nov-2026 12:00:00 UTC] PHP Warning: fixture\n",
    );
    f.write(
        "install/php/php.ini",
        &format!("error_log=\"{}\"", path.display()),
    );
    let roots = f.roots();
    let catalog = sources::discover(&roots);
    let denied = Snapshot::capture(&roots, &catalog, Selection::Source(SourceId::PhpError), &[]);
    assert_eq!(denied.entries.len(), 0);
    assert_eq!(denied.coverage.files[0].status, Status::ApprovalRequired);
    let allowed = AuthorizedFile::approve_external(&Candidate::inspect(&path).unwrap());
    let accepted = Snapshot::capture(
        &roots,
        &catalog,
        Selection::Source(SourceId::PhpError),
        &[allowed],
    );
    assert_eq!(accepted.entries.len(), 1);
}

fn entry(index: usize, utc: Option<DateTime<Utc>>, severity: Severity, message: &str) -> Entry {
    Entry {
        id: format!("entry-{index:05}"),
        source: SourceId::Toolbox,
        aliases: vec![SourceId::Toolbox],
        generation: "generation".into(),
        byte_offset: index as u64,
        severity,
        message: message.into(),
        time_text: None,
        utc,
        time_basis: if utc.is_some() {
            TimeBasis::Utc
        } else {
            TimeBasis::Unknown
        },
        truncated: false,
        incomplete: false,
    }
}

#[test]
fn filters_counts_and_timeline_share_the_same_retained_dataset() {
    let f = Fixture::new();
    let roots = f.roots();
    let mut snapshot = Snapshot::empty(&roots);
    let now = DateTime::parse_from_rfc3339("2026-11-28T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    snapshot.query_time = now;
    for (i, time, severity, message) in [
        (
            0,
            Some(now - Duration::hours(1)),
            Severity::Error,
            "shop failure",
        ),
        (
            1,
            Some(now - Duration::hours(3)),
            Severity::Warning,
            "shop warning",
        ),
        (
            2,
            Some(now - Duration::days(2)),
            Severity::Error,
            "shop older",
        ),
        (
            3,
            Some(now + Duration::hours(1)),
            Severity::Error,
            "shop future",
        ),
        (4, None, Severity::Error, "shop unknown time"),
        (
            5,
            Some(now - Duration::hours(1)),
            Severity::Info,
            "other application",
        ),
    ] {
        snapshot.retain(entry(i, time, severity, message));
    }
    let mut query = Query::new(snapshot.revision());
    query.text = "SHOP".into();
    query.level = LevelFilter::Problems;
    query.time = TimeFilter::Last24Hours;
    let page = snapshot.query(&roots, &query).unwrap();
    assert_eq!(page.matching_entries, 2);
    assert_eq!(page.counts.errors_24h, 1);
    assert_eq!(page.counts.errors_7d, 2);
    assert_eq!(page.counts.warnings_24h, 1);
    assert_eq!(page.counts.unknown_times, 1);
    assert_eq!(page.timeline.len(), 3);
    assert!(matches!(
        page.timeline[1].coverage,
        HourCoverage::NoVerifiedCoverage
    ));
    assert_eq!(
        page.timeline
            .iter()
            .map(|bucket| bucket.errors + bucket.warnings + bucket.other)
            .sum::<usize>(),
        2
    );
    query.time = TimeFilter::Unknown;
    assert_eq!(snapshot.query(&roots, &query).unwrap().entries.len(), 1);
    query.time = TimeFilter::Last7Days;
    query.level = LevelFilter::Level(Severity::Warning);
    assert_eq!(snapshot.query(&roots, &query).unwrap().entries.len(), 1);
}

#[test]
fn paging_is_stable_and_expired_revisions_and_roots_are_typed_errors() {
    let f = Fixture::new();
    let roots = f.roots();
    let mut snapshot = Snapshot::empty(&roots);
    for i in 0..450 {
        snapshot.retain(entry(i, None, Severity::Info, "fixture"));
    }
    let mut query = Query::new(snapshot.revision());
    let first = snapshot.query(&roots, &query).unwrap();
    assert_eq!(first.entries.len(), PAGE_ENTRIES);
    query.offset = first.next_offset.unwrap();
    let second = snapshot.query(&roots, &query).unwrap();
    assert_eq!(second.entries.len(), PAGE_ENTRIES);
    assert_ne!(first.entries[0].id, second.entries[0].id);
    assert_eq!(first.revision, second.revision);
    query.revision += 1;
    assert_eq!(
        snapshot.query(&roots, &query).unwrap_err(),
        QueryError::StaleRevision
    );
    query.revision = snapshot.revision();
    query.offset = 9999;
    assert_eq!(
        snapshot.query(&roots, &query).unwrap_err(),
        QueryError::InvalidQuery
    );
    let other = Fixture::new();
    assert_eq!(
        snapshot.query(&other.roots(), &query).unwrap_err(),
        QueryError::StaleRoots
    );
}

#[test]
fn retention_caps_evict_old_records_and_pages_obey_serialized_byte_limit() {
    let f = Fixture::new();
    let roots = f.roots();
    let mut snapshot = Snapshot::empty(&roots);
    for i in 0..ENTRIES + 5 {
        snapshot.retain(entry(i, None, Severity::Info, "fixture"));
    }
    assert_eq!(snapshot.entries.len(), ENTRIES);
    assert_eq!(snapshot.entries.front().unwrap().byte_offset, 5);
    assert!(snapshot.coverage.limits.contains(&Limit::RetainedEntries));
    let mut large = Snapshot::empty(&roots);
    let text = "large entry ".repeat(4500);
    for i in 0..500 {
        large.retain(entry(i, None, Severity::Info, &text));
    }
    assert!(large.retained_memory() <= RETAINED_BYTES);
    assert!(large.coverage.limits.contains(&Limit::RetainedBytes));
    let page = large.query(&roots, &Query::new(large.revision())).unwrap();
    assert!(page.entries.len() < PAGE_ENTRIES);
    assert!(serde_json::to_vec(&page).unwrap().len() <= PAGE_BYTES);
    assert!(page.next_offset.is_some());
}

#[test]
fn timeline_span_is_bounded_and_does_not_claim_complete_history() {
    let f = Fixture::new();
    let roots = f.roots();
    let mut snapshot = Snapshot::empty(&roots);
    let now = Utc::now();
    snapshot.retain(entry(
        0,
        Some(now - Duration::days(100)),
        Severity::Warning,
        "older",
    ));
    snapshot.retain(entry(1, Some(now), Severity::Error, "recent"));
    let page = snapshot
        .query(&roots, &Query::new(snapshot.revision()))
        .unwrap();
    assert_eq!(page.timeline.len(), TIMELINE_HOURS as usize);
    assert!(page.timeline_clipped);
    assert!(!page.coverage.history_complete);
    assert!(page.coverage.configured_paths_only);
}

#[test]
fn a_busy_newer_generation_keeps_its_tail_and_reports_unscanned_older_files() {
    let f = Fixture::new();
    f.write("install/FileZillaFTP/FileZilla Server.xml", "<FileZillaServer><Settings><Item name=\"Enable logging\">1</Item></Settings></FileZillaServer>");
    f.write(
        "install/FileZillaFTP/Logs/fzs-2026-11-28.log",
        &"new\n".repeat(ENTRIES + 20),
    );
    f.write("install/FileZillaFTP/Logs/fzs-2026-11-27.log", "old\n");
    let roots = f.roots();
    let catalog = sources::discover(&roots);
    let snapshot = Snapshot::capture(
        &roots,
        &catalog,
        Selection::Source(SourceId::Filezilla),
        &[],
    );
    assert_eq!(snapshot.entries.len(), ENTRIES);
    assert!(snapshot.entries.iter().all(|entry| entry.message == "new"));
    assert_eq!(snapshot.coverage.scanned_files, 1);
    assert!(snapshot
        .coverage
        .files
        .iter()
        .any(|file| file.scan.is_none() && file.status == Status::Unresolved));
}

#[test]
fn hard_links_are_deduplicated_and_global_file_cap_is_explicit() {
    let f = Fixture::new();
    f.write("install/FileZillaFTP/FileZilla Server.xml", "<FileZillaServer><Settings><Item name=\"Enable logging\">1</Item></Settings></FileZillaServer>");
    for day in 1..=31 {
        f.write(
            &format!("install/FileZillaFTP/Logs/fzs-2026-10-{day:02}.log"),
            "fixture\n",
        );
    }
    f.write(
        "install/FileZillaFTP/Logs/FileZilla Server.log",
        "single log\n",
    );
    let _ = f.apache("[Sat Nov 28 12:00:00 2026] [core:error] sample\n", "", true);
    let original = f.0.join("install/apache/logs/error.log");
    let link = f.0.join("install/php-alias.log");
    std::fs::hard_link(original, &link).unwrap();
    f.write(
        "install/php/php.ini",
        &format!("error_log=\"{}\"", link.display()),
    );
    let roots = f.roots();
    let catalog = sources::discover(&roots);
    let snapshot = Snapshot::capture(&roots, &catalog, Selection::All, &[]);
    assert_eq!(snapshot.coverage.scanned_files, FILES);
    assert!(snapshot.coverage.limits.contains(&Limit::FileCount));
    assert_eq!(
        snapshot
            .coverage
            .files
            .iter()
            .filter(|file| file.aliases.contains(&SourceId::PhpError))
            .count(),
        1
    );
}

#[test]
fn registered_and_json_escaped_secrets_do_not_cross_snapshot_boundaries() {
    let f = Fixture::new();
    let secret = format!("fixture-secret-{:016x}", rand::random::<u64>());
    crate::diagnostics::register_secrets(std::slice::from_ref(&secret));
    let encoded = secret.replacen('f', "\\u0066", 1);
    f.write("work/logs/session-20261128T010203.000Z-12.jsonl", &format!("{{\"time\":\"2026-11-28T12:00:00Z\",\"event\":\"job_failed\",\"message\":\"{encoded}\",\"unknown\":\"raw-private-field\"}}\n"));
    let roots = f.roots();
    let catalog = sources::discover(&roots);
    let snapshot = Snapshot::capture(&roots, &catalog, Selection::Source(SourceId::Toolbox), &[]);
    let page = snapshot
        .query(&roots, &Query::new(snapshot.revision()))
        .unwrap();
    let json = serde_json::to_string(&page).unwrap();
    assert!(!json.contains(&secret));
    assert!(!json.contains(&encoded));
    assert!(!json.contains("raw-private-field"));
    assert!(json.contains("REDACTED"));
}

#[test]
fn aggregate_input_budget_is_shared_across_files() {
    let f = Fixture::new();
    f.write("install/FileZillaFTP/FileZilla Server.xml", "<FileZillaServer><Settings><Item name=\"Enable logging\">1</Item></Settings></FileZillaServer>");
    let oversized = format!("{}\n", "x".repeat(16 * 1024 + 1)).repeat(65);
    for day in 1..=17 {
        f.write(
            &format!("install/FileZillaFTP/Logs/fzs-2026-10-{day:02}.log"),
            &oversized,
        );
    }
    let roots = f.roots();
    let catalog = sources::discover(&roots);
    let snapshot = Snapshot::capture(
        &roots,
        &catalog,
        Selection::Source(SourceId::Filezilla),
        &[],
    );
    assert!(snapshot.coverage.input_bytes <= INPUT_BYTES);
    assert!(snapshot.coverage.limits.contains(&Limit::InputBytes));
    assert!(snapshot
        .coverage
        .files
        .iter()
        .any(|file| file.scan.is_none()));
}

#[test]
fn shared_files_use_known_alias_formats_without_exposing_raw_toolbox_fields() {
    let f = Fixture::new();
    let raw = "[28-Nov-2026 12:00:00 UTC] PHP Warning: shared PHP fixture\n{\"time\":\"2026-11-28T12:00:00Z\",\"event\":\"job_failed\",\"message\":\"safe JSON message\",\"unknown\":\"private-unknown-field\"}\n{\"unknown\":\"private-malformed-record\"}\n";
    let _ = f.apache(raw, "", true);
    std::fs::create_dir_all(f.0.join("work/logs")).unwrap();
    std::fs::hard_link(
        f.0.join("install/apache/logs/error.log"),
        f.0.join("work/logs/session-20261128T010203.000Z-12.jsonl"),
    )
    .unwrap();
    let roots = f.roots();
    let catalog = sources::discover(&roots);
    for selection in [Selection::All, Selection::Source(SourceId::PhpError)] {
        let snapshot = Snapshot::capture(&roots, &catalog, selection, &[]);
        let page = snapshot
            .query(&roots, &Query::new(snapshot.revision()))
            .unwrap();
        assert_eq!(snapshot.coverage.scanned_files, 1);
        assert_eq!(page.entries.len(), 3);
        assert!(page
            .entries
            .iter()
            .any(|entry| entry.severity == Severity::Warning
                && entry.message.contains("shared PHP fixture")));
        assert!(
            page.entries
                .iter()
                .any(|entry| entry.severity == Severity::Error
                    && entry.message == "safe JSON message")
        );
        let json = serde_json::to_string(&page).unwrap();
        assert!(!json.contains("private-unknown-field"));
        assert!(!json.contains("private-malformed-record"));
    }
}
