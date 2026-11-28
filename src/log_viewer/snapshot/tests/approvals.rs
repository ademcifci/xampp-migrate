use super::*;

fn fixture() -> (Fixture, PathBuf, Roots, LiveSnapshot) {
    let f = Fixture::new();
    let external = f.write(
        "external.log",
        "[28-Nov-2026 12:00:00 UTC] PHP Warning: external fixture\n",
    );
    f.write(
        "install/php/php.ini",
        &format!("log_errors=On\nerror_log=\"{}\"\n", external.display()),
    );
    let roots = f.roots();
    let live = LiveSnapshot::capture(&roots, &sources::discover(&roots), Selection::All, &[]);
    (f, external, roots, live)
}

fn reference(live: &LiveSnapshot, roots: &Roots) -> String {
    live.snapshot()
        .query(roots, &Query::new(live.snapshot().revision()))
        .unwrap()
        .coverage
        .files
        .iter()
        .find_map(|file| file.approval.clone())
        .unwrap()
}

#[test]
fn approval_reference_is_exact_session_scoped_and_stable_across_revisions() {
    let (_fixture, external, roots, mut live) = fixture();
    let original = reference(&live, &roots);
    assert_eq!(original.len(), 64);
    assert_eq!(live.snapshot().entries.len(), 0);
    live.poll_with_discovery(&roots, &[]).unwrap();
    assert_eq!(reference(&live, &roots), original);
    let allowed = live.snapshot().approve_external(&roots, &original).unwrap();
    assert_eq!(allowed.path(), external);
    assert_eq!(
        live.poll_with_discovery(&roots, &[allowed])
            .unwrap()
            .discovered_files,
        1
    );
    assert_eq!(live.snapshot().entries.len(), 1);
    assert!(live
        .snapshot()
        .query(&roots, &Query::new(live.snapshot().revision()))
        .unwrap()
        .coverage
        .files
        .iter()
        .all(|file| file.approval.is_none()));
    let other = LiveSnapshot::capture(&roots, &sources::discover(&roots), Selection::All, &[]);
    assert_ne!(reference(&other, &roots), original);
    assert_eq!(
        other
            .snapshot()
            .approve_external(&roots, &original)
            .unwrap_err(),
        QueryError::StaleApproval
    );
}

#[test]
fn changed_or_unknown_files_cannot_be_approved_through_an_old_reference() {
    let (_f, external, roots, mut live) = fixture();
    let original = reference(&live, &roots);
    std::fs::rename(&external, external.with_extension("old")).unwrap();
    std::fs::write(
        &external,
        "[28-Nov-2026 12:00:00 UTC] PHP Warning: replacement\n",
    )
    .unwrap();
    assert_eq!(
        live.snapshot()
            .approve_external(&roots, &original)
            .unwrap_err(),
        QueryError::StaleApproval
    );
    for unknown in [
        "",
        "../external.log",
        "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
    ] {
        assert_eq!(
            live.snapshot()
                .approve_external(&roots, unknown)
                .unwrap_err(),
            QueryError::StaleApproval
        );
    }
    live.poll_with_discovery(&roots, &[]).unwrap();
    assert_ne!(reference(&live, &roots), original);
    assert!(live.snapshot().entries.is_empty());
    let other = Fixture::new();
    assert_eq!(
        live.snapshot()
            .approve_external(&other.roots(), &original)
            .unwrap_err(),
        QueryError::StaleRoots
    );
}
