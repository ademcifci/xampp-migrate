use super::*;
use crate::log_viewer::files::ExportTarget;

#[test]
fn export_refuses_source_paths_and_hard_links_including_unselected_and_missing_logs() {
    let fixture = Fixture::new();
    let catalog = fixture.apache("error fixture\n", "access fixture\n", false);
    let roots = fixture.roots();
    let snapshot = Snapshot::capture(&roots, &catalog, Selection::All, &[]);
    let access = fixture.0.join("install/apache/logs/access.log");
    let link = fixture.0.join("access-hard-link.txt");
    std::fs::hard_link(&access, &link).unwrap();
    for path in [&access, &link] {
        assert_eq!(
            snapshot.export_target(path, &catalog).unwrap_err(),
            ExportError::SourceFile
        );
    }
    assert_eq!(
        std::fs::read_to_string(&access).unwrap(),
        "access fixture\n"
    );
    std::fs::remove_file(&access).unwrap();
    assert_eq!(
        snapshot
            .export_target(&access, &sources::discover(&roots))
            .unwrap_err(),
        ExportError::SourceFile
    );
    let error = fixture.0.join("install/apache/logs/error.log");
    assert_eq!(
        snapshot.export_target(&error, &[]).unwrap_err(),
        ExportError::SourceFile
    );
    assert!(snapshot
        .export_target(&fixture.0.join("new-export.json"), &catalog)
        .is_ok());
}

#[test]
fn export_source_comparison_keeps_rejected_paths_behind_the_local_file_boundary() {
    let fixture = Fixture::new();
    let mut catalog = fixture.apache("fixture\n", "fixture\n", false);
    let roots = fixture.roots();
    let snapshot = Snapshot::capture(&roots, &catalog, Selection::All, &[]);
    for path in [
        r"\\unreachable.invalid\share\secret.log",
        r"\\?\C:\device.log",
        r"C:\unsafe.log:stream",
    ] {
        // Simulate a discovered but unsupported file without contacting its path.
        catalog[0].files[0].discovered_path = PathBuf::from(path);
        catalog[0].files[0].candidate = None;
        catalog[0].files[0].status = Status::Unsupported;
        assert!(snapshot
            .export_target(&fixture.0.join("safe-export.json"), &catalog)
            .is_ok());
    }
    let source = fixture.0.join("install/apache/logs/error.log");
    assert_eq!(
        snapshot.export_target(&source, &[]).unwrap_err(),
        ExportError::SourceFile
    );
}

#[test]
fn export_writes_privately_and_rejects_changed_files_and_parents() {
    let fixture = Fixture::new();
    let path = fixture.0.join("export.txt");
    let target = ExportTarget::inspect(&path).unwrap();
    assert!(!target.exists());
    target
        .write_private("UTF-8 fixture: café\n".as_bytes())
        .unwrap();
    crate::safety_io::tests::assert_private(&path);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "UTF-8 fixture: café\n"
    );
    assert_eq!(
        target.write_private(b"should not replace"),
        Err(FileError::Changed)
    );
    let target = ExportTarget::inspect(&path).unwrap();
    assert!(target.exists());
    target.write_private(b"confirmed replacement").unwrap();
    crate::safety_io::tests::assert_private(&path);
    let target = ExportTarget::inspect(&path).unwrap();
    std::fs::write(&path, b"changed while confirming").unwrap();
    assert_eq!(target.write_private(b"wrong"), Err(FileError::Changed));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "changed while confirming"
    );
    let parent = fixture.0.join("destination");
    std::fs::create_dir(&parent).unwrap();
    let target = ExportTarget::inspect(&parent.join("new.txt")).unwrap();
    std::fs::rename(&parent, fixture.0.join("old-destination")).unwrap();
    std::fs::create_dir(&parent).unwrap();
    assert_eq!(target.write_private(b"wrong"), Err(FileError::Changed));
    assert!(!parent.join("new.txt").exists());
    for path in [
        parent.clone(),
        fixture.0.join("export.txt:stream"),
        PathBuf::from(r"\\server\share\out.txt"),
    ] {
        assert!(ExportTarget::inspect(&path).is_err());
    }
}

#[test]
fn json_export_limits_escaped_output_without_returning_partial_text() {
    let fixture = Fixture::new();
    let roots = fixture.roots();
    let mut snapshot = Snapshot::empty(&roots);
    for index in 0..400 {
        snapshot.retain(entry(index, None, Severity::Unknown, &"\"".repeat(55_000)));
    }
    assert!(snapshot.retained_memory() <= RETAINED_BYTES);
    assert!(matches!(
        snapshot.export_filtered(&roots, &Query::new(snapshot.revision()), ExportFormat::Json),
        Err(QueryError::CopyLimit)
    ));
}
