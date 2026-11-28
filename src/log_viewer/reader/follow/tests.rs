use super::*;
use std::io::Write;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::current_dir()
            .unwrap()
            .join(".local-work")
            .join(format!("xt-follow-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(path.join("install")).unwrap();
        std::fs::create_dir_all(path.join("work")).unwrap();
        Self(path)
    }
    fn roots(&self) -> Roots {
        Roots::new(&self.0.join("install"), &self.0.join("work")).unwrap()
    }
    fn file(&self, raw: &[u8], external: bool) -> AuthorizedFile {
        let path = self.0.join(if external {
            "outside.log"
        } else {
            "install/follow.log"
        });
        std::fs::write(&path, raw).unwrap();
        AuthorizedFile::approve_external(&Candidate::inspect(&path).unwrap())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn append(file: &AuthorizedFile, bytes: &[u8]) {
    std::fs::OpenOptions::new()
        .append(true)
        .open(file.path())
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

#[test]
fn rebinding_a_renamed_identity_does_not_follow_the_replacement_twice() {
    let f = Fixture::new();
    let roots = f.roots();
    let original = f.file(b"[28-Nov-2026 12:00:00 UTC] PHP Warning: old\n", false);
    let mut entries = Vec::new();
    let (mut cursor, _) =
        Cursor::open(&roots, &original, SourceId::PhpError, TAIL_BYTES, |delta| {
            apply(&mut entries, delta)
        })
        .unwrap();
    let renamed = f.0.join("install/rotated.log");
    std::fs::rename(original.path(), &renamed).unwrap();
    std::fs::write(
        original.path(),
        b"[28-Nov-2026 12:00:00 UTC] PHP Warning: replacement\n",
    )
    .unwrap();
    let replacement = roots
        .authorize(&Candidate::inspect(original.path()).unwrap())
        .unwrap();
    cursor.rebind(&replacement);
    assert_eq!(cursor.identity(), original.identity());
    let moved = roots
        .authorize(&Candidate::inspect(&renamed).unwrap())
        .unwrap();
    cursor.rebind(&moved);
    append(
        &moved,
        b"[28-Nov-2026 12:01:00 UTC] PHP Warning: late old write\n",
    );
    assert!(cursor.finish(|delta| apply(&mut entries, delta)).is_none());
    cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    let finished = cursor.finish(|delta| apply(&mut entries, delta)).unwrap();
    assert!(finished.gaps.contains(&Gap::FollowStopped));
    assert_eq!(entries.len(), 2);
    assert!(!entries
        .iter()
        .any(|entry| entry.message.contains("replacement")));
}
fn apply(entries: &mut Vec<Entry>, delta: Delta) {
    match delta {
        Delta::Append(entry) => {
            assert!(
                !entries.iter().any(|old| old.id == entry.id),
                "duplicate append"
            );
            entries.push(entry);
        }
        Delta::Replace(entry) => {
            let old = entries
                .iter_mut()
                .find(|old| old.id == entry.id)
                .expect("replacement must reference an emitted entry");
            *old = entry;
        }
    }
}

#[test]
fn append_and_late_stack_continuations_replace_the_same_entry() {
    let f = Fixture::new();
    let roots = f.roots();
    let file = f.file(b"28-Nov-2026 12:00:00.000 SEVERE [main] failure\n", false);
    let mut entries = Vec::new();
    let (mut cursor, _) = Cursor::open(
        &roots,
        &file,
        SourceId::TomcatCatalina,
        TAIL_BYTES,
        |delta| apply(&mut entries, delta),
    )
    .unwrap();
    let id = entries[0].id.clone();
    append(&file, b"\tat caf\xc3");
    cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    assert!(!entries[0].message.contains("caf"));
    append(&file, b"\xa9 password=stack-fixture-secret\n");
    let report = cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, id);
    assert!(entries[0].message.contains("café"));
    assert!(!entries[0].message.contains("stack-fixture-secret"));
    assert_eq!(report.coverage.entries, 1);
    let mut changed = false;
    cursor
        .poll(&roots, &[], TAIL_BYTES, |_| changed = true)
        .unwrap();
    assert!(!changed);
}

#[test]
fn a_bom_written_across_polls_is_detected_before_the_first_record() {
    let f = Fixture::new();
    let roots = f.roots();
    let file = f.file(b"", false);
    let mut entries = Vec::new();
    let (mut cursor, _) = Cursor::open(&roots, &file, SourceId::Mercury, TAIL_BYTES, |delta| {
        apply(&mut entries, delta)
    })
    .unwrap();
    append(&file, &[0xff]);
    cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    assert!(entries.is_empty());
    let mut bytes = vec![0xfe];
    bytes.extend("hello 😀\r\n".encode_utf16().flat_map(u16::to_le_bytes));
    append(&file, &bytes);
    let report = cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].message, "hello 😀");
    assert_eq!(report.coverage.encoding, Encoding::Utf16Le);
}

#[test]
fn rename_rotation_drains_the_old_handle_before_the_new_generation() {
    let f = Fixture::new();
    let roots = f.roots();
    let file = f.file(b"old\n", false);
    let mut entries = Vec::new();
    let (mut cursor, _) = Cursor::open(&roots, &file, SourceId::Mercury, TAIL_BYTES, |delta| {
        apply(&mut entries, delta)
    })
    .unwrap();
    let old = f.0.join("old-generation.log");
    std::fs::rename(file.path(), &old).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&old)
        .unwrap()
        .write_all(b"last old\n")
        .unwrap();
    std::fs::write(file.path(), b"new\n").unwrap();
    let report = cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    assert!(report.generation_changed);
    assert!(report.error.is_none());
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.message.as_str())
            .collect::<Vec<_>>(),
        ["old", "last old", "new"]
    );
    assert_ne!(entries[0].generation, entries[2].generation);
}

#[test]
fn copy_truncate_or_same_size_overlap_rewrite_resets_offsets_and_ids() {
    let f = Fixture::new();
    let roots = f.roots();
    let file = f.file(b"original\n", false);
    let mut entries = Vec::new();
    let (mut cursor, _) = Cursor::open(&roots, &file, SourceId::Mercury, TAIL_BYTES, |delta| {
        apply(&mut entries, delta)
    })
    .unwrap();
    std::fs::write(file.path(), b"replaced\n").unwrap();
    let report = cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    assert!(report.generation_changed);
    assert!(report.coverage.gaps.contains(&Gap::Rewritten));
    assert_eq!(entries[1].message, "replaced");
    assert_eq!(entries[1].byte_offset, 0);
    assert_ne!(entries[0].id, entries[1].id);
    std::fs::write(file.path(), b"x\n").unwrap();
    cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    assert_eq!(entries[2].message, "x");
}

#[test]
fn replacement_of_an_external_file_requires_a_new_exact_approval() {
    let f = Fixture::new();
    let roots = f.roots();
    let file = f.file(b"approved\n", true);
    let mut entries = Vec::new();
    let (mut cursor, _) = Cursor::open(&roots, &file, SourceId::Mercury, TAIL_BYTES, |delta| {
        apply(&mut entries, delta)
    })
    .unwrap();
    std::fs::rename(file.path(), f.0.join("old.log")).unwrap();
    std::fs::write(file.path(), b"new external\n").unwrap();
    let report = cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    assert_eq!(report.error, Some(FileError::ApprovalRequired));
    assert_eq!(entries.len(), 1);
    let approval = AuthorizedFile::approve_external(&Candidate::inspect(file.path()).unwrap());
    cursor
        .poll(&roots, &[approval], TAIL_BYTES, |delta| {
            apply(&mut entries, delta)
        })
        .unwrap();
    assert_eq!(entries[1].message, "new external");
}

#[test]
fn catch_up_is_bounded_and_stale_roots_are_refused() {
    let f = Fixture::new();
    let roots = f.roots();
    let file = f.file(b"first\n", false);
    let (mut cursor, _) =
        Cursor::open(&roots, &file, SourceId::Mercury, TAIL_BYTES, |_| {}).unwrap();
    append(&file, &b"next\n".repeat(2000));
    let report = cursor.poll(&roots, &[], 64, |_| {}).unwrap();
    assert!(report.catching_up);
    assert!(report.bytes_read <= 64);
    for _ in 0..50 {
        let report = cursor.poll(&roots, &[], 1024, |_| {}).unwrap();
        assert!(report.bytes_read <= 1024);
        if !report.catching_up {
            break;
        }
    }
    assert!(!cursor.poll(&roots, &[], 1024, |_| {}).unwrap().catching_up);
    assert!(cursor.pending_bytes() < 128 * 1024);
    let other = Fixture::new();
    assert_eq!(
        cursor
            .poll(&other.roots(), &[], TAIL_BYTES, |_| {})
            .unwrap_err(),
        FileError::Changed
    );
}

#[test]
fn a_missing_path_can_reappear_without_following_an_unapproved_file() {
    let f = Fixture::new();
    let roots = f.roots();
    let file = f.file(b"initial\n", false);
    let mut entries = Vec::new();
    let (mut cursor, _) = Cursor::open(&roots, &file, SourceId::Mercury, TAIL_BYTES, |delta| {
        apply(&mut entries, delta)
    })
    .unwrap();
    std::fs::rename(file.path(), f.0.join("moved.log")).unwrap();
    let missing = cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    assert_eq!(missing.error, Some(FileError::Missing));
    assert_eq!(entries.len(), 1);
    std::fs::write(file.path(), b"reappeared\n").unwrap();
    let resumed = cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    assert!(resumed.generation_changed);
    assert!(resumed.error.is_none());
    assert_eq!(entries[1].message, "reappeared");
}

#[test]
fn rotation_with_a_partial_continuation_reports_the_closed_generation_gap() {
    let f = Fixture::new();
    let roots = f.roots();
    let file = f.file(b"28-Nov-2026 12:00:00.000 SEVERE [main] failure\n", false);
    let mut entries = Vec::new();
    let (mut cursor, _) = Cursor::open(
        &roots,
        &file,
        SourceId::TomcatCatalina,
        TAIL_BYTES,
        |delta| apply(&mut entries, delta),
    )
    .unwrap();
    append(&file, b"\tat partial-secret");
    cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    std::fs::rename(file.path(), f.0.join("closed.log")).unwrap();
    std::fs::write(
        file.path(),
        b"28-Nov-2026 12:00:01.000 INFO [main] restarted\n",
    )
    .unwrap();
    let report = cursor
        .poll(&roots, &[], TAIL_BYTES, |delta| apply(&mut entries, delta))
        .unwrap();
    let previous = report.previous.unwrap();
    assert_eq!(previous.incomplete_records, 1);
    assert!(previous.gaps.contains(&Gap::IncompleteRecord));
    assert!(entries[0].incomplete);
    assert!(!entries[0].message.contains("partial-secret"));
}
