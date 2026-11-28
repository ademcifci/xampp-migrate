use super::super::files::Candidate;
use super::*;
use std::path::PathBuf;

fn streamed(
    source: SourceId,
    bytes: &[u8],
    encoding: Encoding,
    chunk: usize,
) -> (Vec<Entry>, Stream) {
    let mut stream = Stream::new(source, "generation".into(), encoding, 0, false);
    let mut entries = Vec::new();
    for part in bytes.chunks(chunk) {
        stream.feed(part, &mut |entry| entries.push(entry));
    }
    stream.finish(&mut |entry| entries.push(entry));
    (entries, stream)
}

#[test]
fn chunk_boundaries_do_not_split_utf8_credentials_or_multiline_records() {
    let raw = "28-Nov-2026 12:00:00.123 SEVERE [main] failure\n\tat example(password=\n fixture-stack-secret)\nCaused by: example\n28-Nov-2026 12:00:01.123 INFO [main] café\n";
    for size in [1, 2, 3, 17, CHUNK_BYTES] {
        let (entries, _) = streamed(
            SourceId::TomcatCatalina,
            raw.as_bytes(),
            Encoding::Utf8OrWindows1252,
            size,
        );
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].severity, records::Severity::Error);
        assert!(!serde_json::to_string(&entries)
            .unwrap()
            .contains("fixture-stack-secret"));
        assert!(entries[1].message.contains("café"));
        assert_eq!(
            entries[1].byte_offset,
            raw.find("28-Nov-2026 12:00:01").unwrap() as u64
        );
    }
}

#[test]
fn utf16_code_units_crlf_and_surrogates_survive_split_reads() {
    for encoding in [Encoding::Utf16Le, Encoding::Utf16Be] {
        let raw = "hello 😀\r\nnext\r\n";
        let bytes: Vec<u8> = raw
            .encode_utf16()
            .flat_map(|u| {
                if encoding == Encoding::Utf16Le {
                    u.to_le_bytes()
                } else {
                    u.to_be_bytes()
                }
            })
            .collect();
        let (entries, _) = streamed(SourceId::Mercury, &bytes, encoding, 1);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].message, "hello 😀");
        assert_eq!(
            entries[1].byte_offset,
            "hello 😀\r\n".encode_utf16().count() as u64 * 2
        );
    }
}

#[test]
fn invalid_bom_encoding_is_withheld_and_ansi_fallback_is_recorded() {
    let (entries, state) = streamed(SourceId::Mercury, b"bad\xff\n", Encoding::Utf8Bom, 1);
    assert!(entries[0].truncated);
    assert!(state.decode_error);
    assert!(!entries[0].message.contains("bad"));
    let (entries, state) = streamed(
        SourceId::Filezilla,
        b"caf\xe9\n",
        Encoding::Utf8OrWindows1252,
        1,
    );
    assert_eq!(entries[0].message, "café");
    assert!(state.windows1252);
}

#[test]
fn oversized_physical_lines_and_logical_records_are_omitted_entirely() {
    let raw = format!("{}fixture-secret\nnext\n", "a".repeat(LINE_BYTES + 1));
    let (entries, _) = streamed(
        SourceId::Mercury,
        raw.as_bytes(),
        Encoding::Utf8OrWindows1252,
        23,
    );
    assert!(entries[0].truncated);
    assert_eq!(entries[1].message, "next");
    assert!(!serde_json::to_string(&entries)
        .unwrap()
        .contains("fixture-secret"));
    let raw = format!(
        "28-Nov-2026 12:00:00.123 SEVERE [main] failure\n{}",
        "\tat example\n".repeat(CONTINUATIONS + 1)
    );
    let (entries, _) = streamed(
        SourceId::TomcatCatalina,
        raw.as_bytes(),
        Encoding::Utf8OrWindows1252,
        7,
    );
    assert!(entries[0].truncated);
    assert!(!entries[0].message.contains("example"));
}

#[test]
fn incomplete_snapshot_records_and_unknown_json_fields_are_never_raw_output() {
    let (entries, _) = streamed(
        SourceId::Mercury,
        b"partial-secret",
        Encoding::Utf8OrWindows1252,
        1,
    );
    assert!(entries[0].incomplete);
    assert!(!entries[0].message.contains("partial-secret"));
    let (entries, _) = streamed(
        SourceId::Toolbox,
        b"{\"unknown\":\"raw-secret\"}\n",
        Encoding::Utf8OrWindows1252,
        5,
    );
    assert!(entries[0].truncated);
    assert!(!serde_json::to_string(&entries)
        .unwrap()
        .contains("raw-secret"));
}

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::current_dir()
            .unwrap()
            .join(".local-work")
            .join(format!("xt-reader-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn file(&self, bytes: &[u8]) -> AuthorizedFile {
        let path = self.0.join("fixture.log");
        std::fs::write(&path, bytes).unwrap();
        AuthorizedFile::approve_external(&Candidate::inspect(&path).unwrap())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn snapshot_budgets_boms_offsets_and_empty_files_are_explicit() {
    let f = Fixture::new();
    let file = f.file(b"\xef\xbb\xbffirst\nsecond\n");
    let mut entries = Vec::new();
    let coverage = scan_file(&file, SourceId::Mercury, 1024, |entry| entries.push(entry)).unwrap();
    assert_eq!(coverage.encoding, Encoding::Utf8Bom);
    assert_eq!(entries[0].byte_offset, 3);
    assert_eq!(entries[1].byte_offset, 9);
    assert_eq!(coverage.bytes_scanned, 16);
    let coverage = scan_file(&file, SourceId::Mercury, 6, |_| {}).unwrap();
    assert!(coverage.bytes_scanned <= 6);
    assert!(coverage.gaps.contains(&Gap::InputLimit));
    let coverage = scan_file(&f.file(b""), SourceId::Mercury, 10, |_| {
        panic!("empty file")
    })
    .unwrap();
    assert_eq!(coverage.entries, 0);
    assert!(coverage.gaps.is_empty());
}

#[test]
fn bounded_tail_discards_partial_stack_before_the_next_header() {
    let f = Fixture::new();
    let raw = format!(
        "{}\n\tat partial-stack-secret\n28-Nov-2026 12:00:00.123 INFO [main] visible\n",
        "padding".repeat(400_000)
    );
    let file = f.file(raw.as_bytes());
    let mut entries = Vec::new();
    let coverage = scan_file(&file, SourceId::TomcatCatalina, 16 * 1024 * 1024, |entry| {
        entries.push(entry)
    })
    .unwrap();
    assert!(coverage.bytes_scanned <= TAIL_BYTES + 3);
    assert!(coverage.gaps.contains(&Gap::TailLimit));
    assert!(coverage.gaps.contains(&Gap::PartialTailRecord));
    assert_eq!(entries.len(), 1);
    assert!(entries[0].message.contains("visible"));
    assert!(!entries[0].message.contains("partial-stack-secret"));
}

#[test]
fn file_replacement_is_refused_before_content_is_read() {
    let f = Fixture::new();
    let file = f.file(b"original\n");
    std::fs::rename(file.path(), f.0.join("old.log")).unwrap();
    std::fs::write(file.path(), b"replacement\n").unwrap();
    assert_eq!(
        scan_file(&file, SourceId::Mercury, 1000, |_| panic!(
            "must not read replacement"
        ))
        .unwrap_err(),
        FileError::Changed
    );
}
