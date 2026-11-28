use super::*;

#[test]
fn parses_supported_headers_without_treating_message_words_as_levels() {
    for (source, text, expected) in [
        (
            SourceId::ApacheError,
            "[Sat Nov 28 12:00:00.123456 2026] [core:error] AH00001: example",
            Severity::Error,
        ),
        (
            SourceId::ApacheError,
            "[Sat Nov 28 12:00:00 2026] [core:info] mentions error and warning",
            Severity::Info,
        ),
        (
            SourceId::PhpError,
            "[28-Nov-2026 12:00:00 UTC] PHP Fatal error: example",
            Severity::Error,
        ),
        (
            SourceId::PhpError,
            "[28-Nov-2026 12:00:00] PHP Warning: example",
            Severity::Warning,
        ),
        (
            SourceId::MariadbError,
            "2026-11-28 12:00:00 0 [Note] example",
            Severity::Notice,
        ),
        (
            SourceId::MariadbError,
            "2026-11-28T12:00:00.123Z 0 [ERROR] example",
            Severity::Error,
        ),
        (
            SourceId::TomcatCatalina,
            "28-Nov-2026 12:00:00.123 SEVERE [main] example",
            Severity::Error,
        ),
        (
            SourceId::TomcatLocalhost,
            "28-Nov-2026 12:00:00.123 INFO [main] error in quoted message",
            Severity::Info,
        ),
        (
            SourceId::Mailpit,
            "time=2026-11-28T12:00:00Z level=error msg=example",
            Severity::Error,
        ),
        (
            SourceId::Mailpit,
            "time=\"2026/11/28 12:00:00\" level=info msg=example",
            Severity::Info,
        ),
    ] {
        assert_eq!(header(source, text).unwrap().severity, expected, "{text}");
    }
    assert!(header(SourceId::Mercury, "ERROR: raw text").is_none());
    assert!(header(SourceId::TomcatCatalina, "a message says SEVERE [main]").is_none());
}

#[test]
fn only_explicit_offsets_and_utc_labels_produce_instants() {
    let local = header(
        SourceId::TomcatCatalina,
        "01-Nov-2026 01:30:00.000 INFO [main] ambiguous local time",
    )
    .unwrap();
    assert_eq!(local.time_basis, TimeBasis::LocalUnresolved);
    assert!(local.utc.is_none());
    let utc = header(
        SourceId::PhpError,
        "[28-Nov-2026 12:00:00 UTC] PHP Warning: example",
    )
    .unwrap();
    assert_eq!(utc.time_basis, TimeBasis::Utc);
    assert_eq!(utc.utc.unwrap().to_rfc3339(), "2026-11-28T12:00:00+00:00");
    let offset = header(
        SourceId::ApacheAccess,
        "127.0.0.1 - user [28/Nov/2026:12:00:00 +1100] \"GET / HTTP/1.1\" 500 10",
    )
    .unwrap();
    assert_eq!(offset.severity, Severity::Error);
    assert_eq!(offset.time_basis, TimeBasis::ExplicitOffset);
    assert_eq!(
        offset.utc.unwrap().to_rfc3339(),
        "2026-11-28T01:00:00+00:00"
    );
    let invalid = header(
        SourceId::MariadbError,
        "2026-02-30 12:00:00 0 [ERROR] invalid date",
    )
    .unwrap();
    assert!(invalid.utc.is_none());
    assert_eq!(invalid.time_basis, TimeBasis::Unknown);
    let named = header(
        SourceId::PhpError,
        "[28-Nov-2026 12:00:00 Australia/Sydney] PHP Warning: example",
    )
    .unwrap();
    assert_eq!(named.time_basis, TimeBasis::LocalUnresolved);
    assert!(named.time_text.unwrap().contains("Australia/Sydney"));
    assert!(named.utc.is_none());
    let numeric = header(
        SourceId::PhpError,
        "[28-Nov-2026 12:00:00 +1100] PHP Warning: example",
    )
    .unwrap();
    assert_eq!(
        numeric.utc.unwrap().to_rfc3339(),
        "2026-11-28T01:00:00+00:00"
    );
}

#[test]
fn toolbox_uses_whitelisted_fields_and_explicit_event_classes() {
    let raw = r#"{"time":"2026-11-28T12:00:00Z","event":"job_failed","message":"safe example","unknown":{"password":"do-not-display"}}"#;
    let entry =
        header(SourceId::Toolbox, raw)
            .unwrap()
            .entry(SourceId::Toolbox, "g", 4, raw, false, false);
    assert_eq!(entry.message, "safe example");
    assert_eq!(entry.severity, Severity::Error);
    assert_eq!(
        header(SourceId::Toolbox, &raw.replace("job_failed", "failed"))
            .unwrap()
            .severity,
        Severity::Error
    );
    assert!(!serde_json::to_string(&entry)
        .unwrap()
        .contains("do-not-display"));
    let unknown = raw.replace("job_failed", "an_unrecognized_event");
    assert_eq!(
        header(SourceId::Toolbox, &unknown).unwrap().severity,
        Severity::Unknown
    );
}

#[test]
fn record_output_reuses_redaction_and_strips_terminal_sequences() {
    let raw = "\u{1b}[31mpassword=fixture-password\u{1b}[0m\nAuthorization: Bearer fixture-token\n\u{1b}]8;;https://example.test\u{7}link\u{1b}]8;;\u{7}";
    let entry = Header::unknown().entry(SourceId::Mercury, "g", 0, raw, false, false);
    assert!(!entry.message.contains("fixture-password"));
    assert!(!entry.message.contains("fixture-token"));
    assert!(!entry.message.contains('\u{1b}'));
    assert!(entry.message.contains("link"));
    assert_eq!(entry.id, "mercury:g:0");
}

#[test]
fn incomplete_and_truncated_records_never_expose_partial_text() {
    for (truncated, incomplete) in [(true, false), (false, true), (true, true)] {
        let entry = Header::unknown().entry(
            SourceId::Mercury,
            "g",
            0,
            "part-of-a-secret",
            truncated,
            incomplete,
        );
        assert!(!entry.message.contains("part-of-a-secret"));
    }
    assert!(crate::diagnostics::sanitize_bounded("password=a", 10).is_none());
}
