use super::*;
use std::io::Write;

const SHA_A: &str = "398ea30e5036010bbebe01d2b1804280424dcc2626e36d8e95155c04d25a0490";

/// Trimmed from https://downloads.mariadb.org/rest-api/mariadb/ (2026-10-31).
const LINES_JSON: &str = r#"{"major_releases": [
  {"release_id": "13.2", "release_name": "13.2", "release_status": "Preview", "release_support_type": null, "release_eol_date": null},
  {"release_id": "13.1", "release_name": "13.1", "release_status": "RC", "release_support_type": "Rolling", "release_eol_date": null},
  {"release_id": "13.0", "release_name": "13.0", "release_status": "Stable", "release_support_type": "Rolling", "release_eol_date": null},
  {"release_id": "12.3", "release_name": "12.3", "release_status": "Stable", "release_support_type": "Long Term Support", "release_eol_date": "2029-06-12"},
  {"release_id": "10.11", "release_name": "10.11", "release_status": "Stable", "release_support_type": "Long Term Support", "release_eol_date": "2028-02-16"}
]}"#;

/// Shaped like https://downloads.mariadb.org/rest-api/mariadb/11.8/.
fn line_json() -> String {
    let file = |v: &str, sha: &str| {
        format!(
            r#"{{"file_name": "mariadb-{v}-winx64.zip", "checksum": {{"md5sum": "x", "sha256sum": "{sha}"}}}},
           {{"file_name": "mariadb-{v}-winx64.msi", "checksum": {{"sha256sum": "{}"}}}},
           {{"file_name": "yum/", "package_type": null, "checksum": {{"md5sum": null, "sha256sum": null}}}},
           {{"file_name": "source/", "checksum": null}}"#,
            "f".repeat(64)
        )
    };
    format!(
        r#"{{"releases": {{
          "11.8.9": {{"release_id": "11.8.9", "release_name": "MariaDB Server 11.8.9", "date_of_release": "2026-08-22", "files": [{}]}},
          "11.8.3": {{"release_id": "11.8.3", "release_name": "MariaDB Server 11.8.3", "date_of_release": "2025-08-01", "files": [{}]}},
          "11.8.2": {{"release_id": "11.8.2", "release_name": "MariaDB Server 11.8.2", "date_of_release": "2025-06-05", "files": []}},
          "11.8.10": {{"release_id": "11.8.10", "release_name": "MariaDB Server 11.8.10", "date_of_release": "2026-10-01", "files": [{}]}},
          "11.8.1": {{"release_id": "11.8.1", "release_name": "MariaDB Server 11.8.1 RC", "date_of_release": "2025-02-13", "files": [{}]}},
          "11.8.0": {{"release_id": "11.8.0", "release_name": "MariaDB Server 11.8.0 Preview", "date_of_release": "2024-12-18", "files": [{}]}}
        }}}}"#,
        file("11.8.9", &SHA_A.to_uppercase()),
        file("11.8.3", &"1".repeat(64)),
        file("11.8.10", "not-a-hash"),
        file("11.8.1", &"2".repeat(64)),
        file("11.8.0", &"3".repeat(64)),
    )
}

fn temp_work(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "xampp-toolbox-test-mariadb-release-{tag}-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

#[test]
fn only_stable_long_term_lines_are_listed() {
    let lines = parse_supported_lines(LINES_JSON, day(2026, 10, 31)).unwrap();
    assert_eq!(
        lines.iter().map(|l| l.line.as_str()).collect::<Vec<_>>(),
        ["12.3", "10.11"]
    );
    assert_eq!(lines[0].end_of_life, day(2029, 6, 12));
}

#[test]
fn line_releases_keep_general_availability_zips_with_valid_hashes() {
    let releases = parse_line_releases(&line_json()).unwrap();
    let versions: Vec<_> = releases.iter().map(|r| r.version.as_str()).collect();
    assert_eq!(
        versions,
        ["11.8.9", "11.8.3"],
        "RC, Preview, no zip and a malformed hash are left out; numeric order"
    );
    assert_eq!(
        releases[0].published_sha256, SHA_A,
        "hashes are lower-cased"
    );
    assert_eq!(releases[0].zip_name, "mariadb-11.8.9-winx64.zip");
    assert_eq!(releases[0].release_date, Some(day(2026, 8, 22)));
}

#[test]
fn selects_by_line_or_exact_general_availability_version() {
    let releases = parse_line_releases(&line_json()).unwrap();
    assert_eq!(select_release(&releases, "11.8").unwrap().version, "11.8.9");
    assert_eq!(
        select_release(&releases, "11.8.3").unwrap().version,
        "11.8.3",
        "older patch releases stay pinnable"
    );
    assert!(select_release(&releases, "11.8.1").is_err(), "RC");
    assert!(select_release(&releases, "11.8.4").is_err());
    assert!(select_release(&[], "11.8").is_err());
    assert_eq!(requested_line("11.8.3").unwrap(), "11.8");
    assert_eq!(requested_line("10.11").unwrap(), "10.11");
    assert!(requested_line("latest").is_err());
    assert!(requested_line("10.x").is_err());
}

#[test]
fn ended_and_unknown_lines_are_refused() {
    let table = support::builtin_support();
    let today = day(2026, 10, 31);
    refuse_unsupported_line("10.11", &table, today).unwrap();
    refuse_unsupported_line("12.3", &table, today).unwrap();
    let ended = refuse_unsupported_line("10.6", &table, today)
        .unwrap_err()
        .to_string();
    assert!(ended.contains("stopped getting security fixes"), "{ended}");
    assert!(refuse_unsupported_line("10.4", &table, today).is_err());
    let rolling = refuse_unsupported_line("13.0", &table, today)
        .unwrap_err()
        .to_string();
    assert!(
        rolling.contains("isn't a supported long-term line"),
        "{rolling}"
    );
}

#[test]
fn both_published_hashes_must_agree() {
    let releases = parse_line_releases(&line_json()).unwrap();
    // As archive.mariadb.org writes it (M0).
    let sums = parse_sha256sums(&format!(
        "{}  ./mariadb-11.8.9-winx64-debugsymbols.zip\n{}  ./mariadb-11.8.9-winx64.msi\n{SHA_A}  ./mariadb-11.8.9-winx64.zip\n",
        "d".repeat(64),
        "e".repeat(64)
    ));
    check_published_hashes_agree(&releases[0], &sums).unwrap();
    let other = parse_sha256sums(&format!("{}  ./mariadb-11.8.9-winx64.zip", "0".repeat(64)));
    assert!(check_published_hashes_agree(&releases[0], &other)
        .unwrap_err()
        .to_string()
        .contains("two different"));
    assert!(check_published_hashes_agree(&releases[0], &BTreeMap::new()).is_err());
}

#[test]
fn pin_addresses_are_https_archive_then_mirror() {
    let releases = parse_line_releases(&line_json()).unwrap();
    let release = release_for(&releases[0]);
    assert_eq!(
        release.download_urls,
        [
            "https://archive.mariadb.org/mariadb-11.8.9/winx64-packages/mariadb-11.8.9-winx64.zip",
            "https://mirror.mariadb.org/mariadb-11.8.9/winx64-packages/mariadb-11.8.9-winx64.zip",
        ]
    );
}

fn release(version: &str, sha: &str) -> MariaDbRelease {
    MariaDbRelease {
        version: version.into(),
        zip_name: format!("mariadb-{version}-winx64.zip"),
        download_urls: vec![format!(
            "{ARCHIVE_URL}mariadb-{version}/winx64-packages/mariadb-{version}-winx64.zip"
        )],
        expected_sha256: sha.into(),
        zip_size_bytes: None,
        release_date: None,
    }
}

#[test]
fn pins_are_found_by_version_or_line() {
    let work = temp_work("pins");
    save_pin(&work, release("10.11.18", "a")).unwrap();
    save_pin(&work, release("10.11.19", "b")).unwrap();
    save_pin(&work, release("11.8.9", "c")).unwrap();
    save_pin(&work, release("10.11.19", "b2")).unwrap();
    assert_eq!(load_pinned(&work).len(), 3, "re-pinning replaces");
    assert_eq!(find_pinned(&work, "10.11").unwrap().expected_sha256, "b2");
    assert_eq!(find_pinned(&work, "10.11.18").unwrap().expected_sha256, "a");
    assert_eq!(find_pinned(&work, "11.8").unwrap().version, "11.8.9");
    assert!(find_pinned(&work, "12.3").is_none());
    assert!(find_pinned(&work, "10.11.17").is_none());
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn offline_choices_list_supported_lines_with_pins() {
    let work = temp_work("choices");
    save_pin(&work, release("10.11.18", "a")).unwrap();
    save_pin(&work, release("10.11.19", "b")).unwrap();
    let choices = choices(&work, false).unwrap();
    assert!(!choices.online && !choices.support_refreshed);
    let lines: Vec<_> = choices.lines.iter().map(|l| l.line.as_str()).collect();
    assert!(lines.starts_with(&["10.11", "11.4"]), "{lines:?}");
    assert!(!lines.contains(&"10.4"), "ended lines aren't offered");
    assert_eq!(choices.lines[0].pinned, ["10.11.19", "10.11.18"]);
    assert!(choices.lines[0].latest.is_none(), "unknown offline");
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn support_refresh_replaces_only_the_lines_it_has() {
    let work = temp_work("refresh");
    std::fs::write(
        support::support_override_path(&work),
        r#"[{"line":"10.5","end_of_life":"2025-06-24","recorded":"2026-01-01"},{"line":"10.11","end_of_life":"2027-01-01","recorded":"2026-01-01"}]"#,
    )
    .unwrap();
    save_support_override(
        &work,
        parse_supported_lines(LINES_JSON, day(2026, 10, 31)).unwrap(),
    )
    .unwrap();
    let saved: Vec<LineSupport> = serde_json::from_str(
        &std::fs::read_to_string(support::support_override_path(&work)).unwrap(),
    )
    .unwrap();
    assert_eq!(
        saved.iter().map(|e| e.line.as_str()).collect::<Vec<_>>(),
        ["10.5", "10.11", "12.3"]
    );
    assert_eq!(saved[1].end_of_life, day(2028, 2, 16));
    let _ = std::fs::remove_dir_all(&work);
}

fn write_zip(path: &Path, files: &[&str]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for f in files {
        if f.ends_with('/') {
            zip.add_directory(*f, options).unwrap();
        } else {
            zip.start_file(*f, options).unwrap();
            zip.write_all(b"x").unwrap();
        }
    }
    zip.finish().unwrap();
}

fn official_layout(version: &str) -> Vec<String> {
    let top = format!("mariadb-{version}-winx64");
    let mut files: Vec<String> = REQUIRED_FILES
        .iter()
        .map(|f| format!("{top}/{f}"))
        .collect();
    files.push(format!("{top}/lib/plugin/"));
    files.push(format!("{top}/lib/plugin/ha_example.dll"));
    files.push(format!("{top}/COPYING"));
    files
}

fn pinned_archive(work: &Path, version: &str, files: &[String]) -> MariaDbRelease {
    let mut r = release(version, "");
    let archive = archive_path(work, &r);
    write_zip(
        &archive,
        &files.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    r.expected_sha256 = crate::hash::sha256_file(&archive).unwrap();
    r
}

#[test]
fn extracts_unwrapping_the_top_folder_and_replaces_an_old_extraction() {
    let work = temp_work("extract");
    let r = pinned_archive(&work, "11.8.9", &official_layout("11.8.9"));
    let stale = extracted_dir(&work, &r);
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("left-over.txt"), "old").unwrap();
    let dir = download_and_extract(&work, &r).unwrap();
    assert_eq!(dir, work.join("mariadb-staged").join("mariadb-11.8.9"));
    assert!(dir.join("bin").join("mysqld.exe").is_file());
    assert!(dir
        .join("lib")
        .join("plugin")
        .join("ha_example.dll")
        .is_file());
    assert!(!dir.join("left-over.txt").exists());
    assert!(!work
        .join("mariadb-staged")
        .join("mariadb-11.8.9.partial")
        .exists());
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn refuses_builds_missing_programs_or_laid_out_differently() {
    let work = temp_work("missing");
    let mut files = official_layout("11.8.9");
    files.retain(|f| !f.ends_with("mariadb-upgrade.exe"));
    let r = pinned_archive(&work, "11.8.9", &files);
    let err = download_and_extract(&work, &r).unwrap_err().to_string();
    assert!(err.contains("bin/mariadb-upgrade.exe"), "{err}");
    assert!(!extracted_dir(&work, &r).exists());

    let mut files = official_layout("11.8.9");
    files.push("stray.txt".into());
    let r = pinned_archive(&work, "11.8.9", &files);
    assert!(download_and_extract(&work, &r)
        .unwrap_err()
        .to_string()
        .contains("one folder"));

    let r = pinned_archive(&work, "11.8.9", &official_layout("11.8.3"));
    assert!(
        download_and_extract(&work, &r).is_err(),
        "top folder must name the pinned version"
    );
    assert!(!work
        .join("mariadb-staged")
        .join("mariadb-11.8.9.partial")
        .exists());
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn a_cached_archive_with_the_wrong_hash_is_not_used() {
    let work = temp_work("tampered");
    let r = release("11.8.9", &"0".repeat(64));
    let archive = archive_path(&work, &r);
    write_zip(&archive, &["x"]);
    assert!(!archive_matches(&archive, &r.expected_sha256).unwrap());
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn zip_names_and_addresses_are_constrained() {
    assert!(is_safe_zip_name("mariadb-11.8.9-winx64.zip", "11.8.9"));
    assert!(!is_safe_zip_name("mariadb-11.8.9-winx64.msi", "11.8.9"));
    assert!(!is_safe_zip_name("../mariadb-11.8.9-winx64.zip", "11.8.9"));
    assert!(!is_safe_zip_name("mariadb-11.8.3-winx64.zip", "11.8.9"));
    assert!(!is_safe_zip_name("mariadb-..-winx64.zip", ".."));
    let work = temp_work("http");
    let mut r = release("11.8.9", &"0".repeat(64));
    r.download_urls = vec!["http://archive.mariadb.org/x.zip".into()];
    let err = ensure_archive(&work, &r).unwrap_err().to_string();
    assert!(
        err.contains("invalid MariaDB release"),
        "plain http is never used: {err}"
    );
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn a_damaged_pin_file_is_never_replaced_by_a_new_pin() {
    let work = std::env::temp_dir().join(format!(
        "xampp-mariadb-pins-damaged-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&work).unwrap();
    save_pin(&work, release("10.11.18", "a")).unwrap();
    let path = known_releases_path(&work);
    std::fs::write(&path, "[ { truncated").unwrap();
    let refused = save_pin(&work, release("10.11.19", "b"))
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("is damaged") && refused.contains("left as it is"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "[ { truncated");
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn refreshing_support_data_never_overwrites_a_damaged_override() {
    let work = std::env::temp_dir().join(format!(
        "xampp-toolbox-test-mariadb-refresh-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&work).unwrap();
    let path = support::support_override_path(&work);
    let bad = b"[{\"line\": oops";
    std::fs::write(&path, bad).unwrap();
    let fresh = support::builtin_support();
    let error = save_support_override(&work, fresh.clone())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("is damaged") && error.contains("left as it is"),
        "{error}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), bad);
    std::fs::remove_file(&path).unwrap();
    save_support_override(&work, fresh.clone()).unwrap();
    let written: Vec<support::LineSupport> =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(written.len(), fresh.len());
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn invalid_pin_is_rejected_before_cached_archive_is_touched() {
    let work = temp_work("invalid-pin");
    let mut r = pinned_archive(&work, "11.8.9", &official_layout("11.8.9"));
    let path = archive_path(&work, &r);
    r.download_urls = vec!["https://example.com/other.zip".into()];
    assert!(ensure_archive(&work, &r).is_err());
    assert!(path.exists());
    r.download_urls = vec![format!(
        "{ARCHIVE_URL}mariadb-{}/winx64-packages/{}",
        r.version, r.zip_name
    )];
    r.expected_sha256 = "bad".into();
    assert!(ensure_archive(&work, &r).is_err());
    assert!(path.exists());
    let _ = std::fs::remove_dir_all(&work);
}
