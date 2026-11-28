use super::*;

#[test]
fn filtered_copy_spans_pages_with_one_revision_and_redacted_metadata() {
    let fixture = Fixture::new();
    let mut log = String::new();
    for index in 0..650 {
        let level = if index < 450 { "Warning" } else { "Notice" };
        log.push_str(&format!("[28-Nov-2026 12:00:00 UTC] PHP {level}: copy-fixture-{index:04} password=copy-secret-123\n"));
    }
    let path = fixture.write("install/php/error.log", &log);
    fixture.write(
        "install/php/php.ini",
        &format!("log_errors=On\nerror_log=\"{}\"\n", path.display()),
    );
    let roots = fixture.roots();
    let mut snapshot = Snapshot::capture(&roots, &sources::discover(&roots), Selection::All, &[]);
    snapshot.query_time = DateTime::parse_from_rfc3339("2026-11-28T13:00:00Z")
        .unwrap()
        .to_utc();
    let mut query = Query::new(snapshot.revision());
    query.source = Some(SourceId::PhpError);
    query.level = LevelFilter::Problems;
    query.text = "copy-fixture".into();
    query.time = TimeFilter::Since(
        DateTime::parse_from_rfc3339("2026-11-28T11:00:00Z")
            .unwrap()
            .to_utc(),
    );
    query.offset = 200;
    let copied = snapshot.copy_filtered(&roots, &query).unwrap();
    assert_eq!(copied.entries, 450);
    assert!(!copied.text.contains("copy-secret-123"));
    assert!(copied.text.contains("[REDACTED]"));
    assert!(copied.text.contains("History is incomplete"));
    assert!(!copied.text.contains("copy-fixture-0450"));
    for index in 0..450 {
        assert_eq!(
            copied
                .text
                .matches(&format!("copy-fixture-{index:04}"))
                .count(),
            1
        );
    }
    let metadata: serde_json::Value = serde_json::from_str(
        copied
            .text
            .split("Metadata (JSON):\n")
            .nth(1)
            .unwrap()
            .split("\n\nEntries:\n")
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(metadata["revision"], snapshot.revision());
    assert_eq!(metadata["filters"]["offset"], 0);
    assert_eq!(metadata["matching_entries"], 450);
    assert_eq!(metadata["coverage"]["history_complete"], false);
    assert_eq!(metadata["coverage"]["retained_entries"], 650);
    assert!(metadata["entries"].as_array().unwrap().is_empty());
    query.revision += 1;
    assert_eq!(
        snapshot.copy_filtered(&roots, &query).unwrap_err(),
        QueryError::StaleRevision
    );
    query.revision = snapshot.revision();
    assert_eq!(
        snapshot
            .copy_filtered(&Fixture::new().roots(), &query)
            .unwrap_err(),
        QueryError::StaleRoots
    );
    query.text = "no matches".into();
    let empty = snapshot.copy_filtered(&roots, &query).unwrap();
    assert_eq!(empty.entries, 0);
    assert!(empty.text.contains("\"coverage\""));
}

#[test]
fn filtered_copy_omits_session_approval_capabilities() {
    let fixture = Fixture::new();
    let path = fixture.write("external.log", "private unapproved contents\n");
    fixture.write(
        "install/php/php.ini",
        &format!("log_errors=On\nerror_log=\"{}\"\n", path.display()),
    );
    let roots = fixture.roots();
    let snapshot = Snapshot::capture(&roots, &sources::discover(&roots), Selection::All, &[]);
    let query = Query::new(snapshot.revision());
    let page = snapshot.query(&roots, &query).unwrap();
    let reference = page
        .coverage
        .files
        .iter()
        .find_map(|file| file.approval.as_ref())
        .unwrap();
    let copied = snapshot.copy_filtered(&roots, &query).unwrap();
    assert!(!copied.text.contains(reference));
    assert!(!copied.text.contains("private unapproved contents"));
    assert!(copied.text.contains("approval_required"));
}
