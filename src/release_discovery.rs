use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::{MigrateError, Result};
use crate::hash::{md5_file, sha256_file};
use crate::release::{self, version_key, XamppRelease};

/// SourceForge's own file-listing feed for this project — the same host
/// `release.rs`'s download URLs already point to. Unlike
/// apachefriends.org/download.html (client-rendered, only shows the latest
/// few versions, no machine-readable checksum) or the ApacheFriends
/// xampp-build GitHub repo (build *source*, not a release host — no
/// GitHub Releases, no per-bundle checksums), this is a stable, structured
/// feed that lists every version SourceForge is actually serving, with an
/// MD5 per file.
const RELEASE_FEED_URL: &str = "https://sourceforge.net/projects/xampp/rss?path=/XAMPP%20Windows";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredRelease {
    pub version: String,
    pub zip_name: String,
    pub download_url: String,
    pub size_bytes: Option<u64>,
    /// MD5 published by the feed for this exact file. Used only as a sanity
    /// cross-check at pin time, never as the trust anchor — see `hash::md5_file`.
    pub sourceforge_md5: Option<String>,
}

pub fn fetch_available_versions() -> Result<Vec<DiscoveredRelease>> {
    // download client: proxy wanted
    let client = reqwest::blocking::Client::builder()
        // The feed's MD5 checks the download, so it must not come over HTTP.
        .https_only(true)
        .redirect(reqwest::redirect::Policy::limited(10))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| MigrateError::Other(e.to_string()))?;

    let response = client
        .get(RELEASE_FEED_URL)
        .send()
        .map_err(|e| MigrateError::Other(format!("release feed request failed: {e}")))?;

    if !response.status().is_success() {
        return Err(MigrateError::Other(format!(
            "release feed HTTP {}",
            response.status()
        )));
    }

    let body = crate::safety_io::read_text_limited(response, crate::safety_io::MAX_METADATA_BYTES)
        .map_err(|e| MigrateError::Other(format!("release feed read failed: {e}")))?;

    parse_feed(&body)
}

/// Parses SourceForge's RSS item list with plain regex rather than pulling
/// in an XML dependency: the feed's shape (one flat `<item>` per file, a
/// CDATA title, a sibling `media:hash`/`filesize`) has been stable for
/// years and is simple enough that a full XML parser would be overkill.
fn parse_feed(xml: &str) -> Result<Vec<DiscoveredRelease>> {
    let item_re = Regex::new(r"(?s)<item>(.*?)</item>").unwrap();
    // Only the plain installable ZIP (not SourceForge portable .7z / installer.exe) — the
    // only layout `stage` knows how to extract. Rust's regex engine has no
    // backreferences, so the version is captured separately from the path
    // segment and the filename and cross-checked in code below.
    let title_re = Regex::new(
        r#"<title><!\[CDATA\[/XAMPP Windows/([0-9]+\.[0-9]+\.[0-9]+)/xampp-windows-x64-([0-9]+\.[0-9]+\.[0-9]+)-0-([A-Za-z0-9]+)\.zip\]\]></title>"#,
    )
    .unwrap();
    let md5_re = Regex::new(r#"<media:hash algo="md5">([0-9a-fA-F]{32})</media:hash>"#).unwrap();
    let size_re = Regex::new(r#"filesize="([0-9]+)""#).unwrap();

    let mut out = Vec::new();
    for item in item_re.captures_iter(xml) {
        let block = &item[1];
        let Some(title) = title_re.captures(block) else {
            continue;
        };
        let path_version = &title[1];
        let filename_version = &title[2];
        if path_version != filename_version {
            continue;
        }
        let version = path_version.to_string();
        let toolset = &title[3];
        let zip_name = format!("xampp-windows-x64-{version}-0-{toolset}.zip");
        let download_url = format!(
            "https://downloads.sourceforge.net/project/xampp/XAMPP%20Windows/{version}/{zip_name}"
        );
        let sourceforge_md5 = md5_re.captures(block).map(|c| c[1].to_lowercase());
        let size_bytes = size_re
            .captures(block)
            .and_then(|c| c[1].parse::<u64>().ok());

        out.push(DiscoveredRelease {
            version,
            zip_name,
            download_url,
            size_bytes,
            sourceforge_md5,
        });
    }

    out.sort_by_key(|r| std::cmp::Reverse(version_key(&r.version)));
    out.dedup_by(|a, b| a.version == b.version);
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinReport {
    pub version: String,
    pub archive_path: PathBuf,
    pub archive_bytes: u64,
    pub sha256: String,
    pub sourceforge_md5_matched: bool,
    /// True only when the caller supplied an independently obtained SHA-256
    /// and it matched the download.
    #[serde(default)]
    pub sha256_verified_independently: bool,
    pub pinned: bool,
    /// Plain-language statement of what the pin does and does not prove.
    #[serde(default)]
    pub trust_note: String,
}

/// What a pin proves, for the CLI, GUI and logs.
pub fn pin_trust_note(
    feed_md5_matched: bool,
    independent_sha256: bool,
    feed_md5_overridden: bool,
) -> String {
    if independent_sha256 {
        return "The SHA-256 was computed locally from the download and matches the SHA-256 you supplied from an independent source."
            .into();
    }
    let md5 = if feed_md5_matched {
        "it was only cross-checked against the MD5 in the SourceForge feed, which comes from the same host as the file"
    } else if feed_md5_overridden {
        "the feed published no MD5 and you chose to pin without one, so nothing cross-checked it"
    } else {
        "the feed published no MD5, so nothing cross-checked it"
    };
    format!(
        "Unverified first pin: the SHA-256 was computed locally from this download (trust on first use); {md5}. It only guards later re-downloads."
    )
}

/// Rejects `expected` unless it is 64 hex digits equal to `actual`.
pub fn check_expected_sha256(expected: &str, actual: &str) -> Result<()> {
    let expected = expected.trim();
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(MigrateError::GateBlocked(
            "The expected SHA-256 must be 64 hexadecimal characters.".into(),
        ));
    }
    if !expected.eq_ignore_ascii_case(actual) {
        return Err(MigrateError::GateBlocked(format!(
            "The download's SHA-256 ({actual}) does not match the expected SHA-256 you supplied ({expected}); refusing to pin."
        )));
    }
    Ok(())
}

/// Downloads `version`'s ZIP (if not already present at
/// `work_root/<zip_name>` — the same place `stage` looks for it, so a
/// successful pin is immediately reusable by `stage` without a second
/// download), hashes it, cross-checks the feed's MD5, and — only if
/// `approve` is set — records the computed SHA256 into
/// `known-releases.json`. Mirrors the manual process already used to
/// pin 8.2.12, made repeatable and auditable for any other version.
/// Whether `approve` may record a pin when the feed did not publish an MD5.
pub fn pin_approve_allowed(
    sourceforge_md5_matched: bool,
    approve: bool,
    allow_without_feed_md5: bool,
) -> Result<()> {
    if approve && !sourceforge_md5_matched && !allow_without_feed_md5 {
        return Err(MigrateError::GateBlocked(
            "SourceForge did not publish an MD5 for this file; refusing to pin on SHA256 alone. \
             Pass --without-feed-md5 (CLI) or withoutFeedMd5 (GUI) only if you have independently \
             verified this is the official XAMPP build."
                .into(),
        ));
    }
    Ok(())
}

/// Refuses to replace an existing pin with a different hash unless the
/// operator supplied that hash independently (`--expected-sha256`).
fn check_repin(
    version: &str,
    existing_sha256: Option<&str>,
    new_sha256: &str,
    independent: bool,
) -> Result<()> {
    match existing_sha256 {
        Some(old) if !old.eq_ignore_ascii_case(new_sha256) && !independent => {
            Err(MigrateError::GateBlocked(format!(
                "XAMPP {version} is already pinned with SHA-256 {old}, but this download is {new_sha256}. Not replacing the existing pin. If the file really changed, check the new hash against a source you trust and run the pin again with --expected-sha256 (GUI: Expected SHA-256) set to it."
            )))
        }
        _ => Ok(()),
    }
}

pub fn pin_version(
    work_root: &Path,
    version: &str,
    approve: bool,
    allow_without_feed_md5: bool,
) -> Result<PinReport> {
    pin_version_expecting(work_root, version, approve, allow_without_feed_md5, None)
}

/// Like [`pin_version`], with an optional SHA-256 obtained independently of
/// the download host; when given, it must match before anything is pinned.
pub fn pin_version_expecting(
    work_root: &Path,
    version: &str,
    approve: bool,
    allow_without_feed_md5: bool,
    expected_sha256: Option<&str>,
) -> Result<PinReport> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work_root,
        "pin a XAMPP release",
    )?;
    let candidates = fetch_available_versions()?;
    let found = candidates
        .into_iter()
        .find(|r| r.version == version)
        .ok_or_else(|| {
            MigrateError::Other(format!(
                "version {version} not found in the SourceForge release feed; run `release list --online` to see what's available"
            ))
        })?;

    std::fs::create_dir_all(work_root)?;
    let archive_path = work_root.join(&found.zip_name);
    // Pinning makes this file the trusted one: always a fresh download,
    // never a file that was already in the work folder (stale, or put there).
    // The download goes to a candidate beside it, and replaces the cached
    // archive only once every gate has passed: a refused re-pin or a preview
    // must not swap a verified cached ZIP for the bytes it refused (pass 30 L4).
    let candidate_path = pin_candidate_path(&archive_path);
    remove_if_present(&candidate_path)?;
    let outcome = check_and_pin(
        work_root,
        &found,
        &candidate_path,
        approve,
        allow_without_feed_md5,
        expected_sha256,
    );
    let place = match &outcome {
        // Approved and recorded: the candidate is now the trusted file.
        Ok(c) if c.pinned => true,
        // A preview fills an empty slot (as before), but never replaces a
        // file already there.
        Ok(_) => !archive_path.exists(),
        Err(_) => false,
    };
    if place {
        crate::component_swap::rename_with_retry(
            &candidate_path,
            &archive_path,
            crate::component_swap::JOURNAL_CLOSE_TIMEOUT,
        )?;
    } else {
        let _ = remove_if_present(&candidate_path);
    }
    let checked = outcome?;
    Ok(PinReport {
        version: found.version,
        archive_path,
        archive_bytes: checked.archive_bytes,
        sha256: checked.sha256,
        sourceforge_md5_matched: checked.sourceforge_md5_matched,
        sha256_verified_independently: checked.independent,
        pinned: checked.pinned,
        trust_note: checked.trust_note,
    })
}

/// Where a pin downloads before it is trusted.
fn pin_candidate_path(archive_path: &Path) -> std::path::PathBuf {
    let mut name = archive_path.as_os_str().to_owned();
    name.push(".pin-candidate");
    std::path::PathBuf::from(name)
}

fn remove_if_present(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => Ok(result?),
    }
}

struct PinChecked {
    archive_bytes: u64,
    sha256: String,
    sourceforge_md5_matched: bool,
    independent: bool,
    pinned: bool,
    trust_note: String,
}

/// Downloads to `archive_path` (the candidate), runs every gate and, when
/// approved, records the pin.
fn check_and_pin(
    work_root: &Path,
    found: &DiscoveredRelease,
    archive_path: &Path,
    approve: bool,
    allow_without_feed_md5: bool,
    expected_sha256: Option<&str>,
) -> Result<PinChecked> {
    crate::jobs::download_file(&found.download_url, archive_path)?;

    let header = crate::stage::read_header(archive_path, 8)
        .map_err(|e| crate::stage::archive_locked_hint(archive_path, e))?;
    if !release::is_zip_magic(&header) {
        return Err(MigrateError::Other(format!(
            "downloaded file is not a ZIP archive: {}",
            archive_path.display()
        )));
    }

    let archive_bytes = std::fs::metadata(archive_path)?.len();
    let sha256 = sha256_file(archive_path)
        .map_err(|e| crate::stage::archive_locked_hint(archive_path, e))?;

    let sourceforge_md5_matched = match &found.sourceforge_md5 {
        Some(expected_md5) => {
            let actual_md5 = md5_file(archive_path)
                .map_err(|e| crate::stage::archive_locked_hint(archive_path, e))?;
            if !actual_md5.eq_ignore_ascii_case(expected_md5) {
                return Err(MigrateError::Other(format!(
                    "downloaded file's MD5 ({actual_md5}) does not match the MD5 the release feed published ({expected_md5}) for {}; refusing to pin",
                    found.zip_name
                )));
            }
            true
        }
        None => false,
    };

    let independent = match expected_sha256.map(str::trim).filter(|e| !e.is_empty()) {
        Some(expected) => {
            check_expected_sha256(expected, &sha256)?;
            true
        }
        None => false,
    };
    // An independently verified hash replaces the feed-MD5 requirement.
    pin_approve_allowed(
        sourceforge_md5_matched || independent,
        approve,
        allow_without_feed_md5,
    )?;
    // A version that is already pinned (or built in) has a hash the app
    // trusts. A download that disagrees replaces it only on the strength of a
    // hash the operator supplied from somewhere else.
    if approve {
        let existing = release::by_version(work_root, &found.version);
        check_repin(
            &found.version,
            existing.as_ref().map(|r| r.expected_sha256.as_str()),
            &sha256,
            independent,
        )?;
    }
    let trust_note = pin_trust_note(
        sourceforge_md5_matched,
        independent,
        allow_without_feed_md5 && !sourceforge_md5_matched,
    );

    let pinned = if approve {
        release::pin_release(
            work_root,
            XamppRelease {
                version: found.version.clone(),
                zip_name: found.zip_name.clone(),
                download_url: found.download_url.clone(),
                expected_sha256: sha256.clone(),
                zip_size_bytes: found.size_bytes,
            },
        )?;
        true
    } else {
        false
    };

    Ok(PinChecked {
        archive_bytes,
        sha256,
        sourceforge_md5_matched,
        independent,
        pinned,
        trust_note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_existing_pin_is_replaced_only_with_an_independently_supplied_hash() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        assert!(check_repin("8.2.12", None, &b, false).is_ok());
        assert!(check_repin("8.2.12", Some(&a), &a.to_uppercase(), false).is_ok());
        let e = check_repin("8.2.12", Some(&a), &b, false)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("already pinned") && e.contains(&a) && e.contains(&b),
            "{e}"
        );
        assert!(check_repin("8.2.12", Some(&a), &b, true).is_ok());
    }

    #[test]
    fn expected_sha256_must_match_and_notes_are_explicit() {
        let h = "a".repeat(64);
        assert!(check_expected_sha256(&h.to_uppercase(), &h).is_ok());
        assert!(check_expected_sha256(&"b".repeat(64), &h).is_err());
        assert!(check_expected_sha256("abc", &h).is_err());
        assert!(pin_trust_note(true, false, false).contains("only cross-checked"));
        assert!(pin_trust_note(false, false, true).contains("without one"));
        assert!(pin_trust_note(false, true, false).contains("independent"));
    }

    const SAMPLE_FEED: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<rss><channel>
  <item>
    <title><![CDATA[/XAMPP Windows/8.2.12/xampp-windows-x64-8.2.12-0-VS16.zip]]></title>
    <link>https://sourceforge.net/projects/xampp/files/XAMPP%20Windows/8.2.12/xampp-windows-x64-8.2.12-0-VS16.zip/download</link>
    <media:content url="x" filesize="255789365"><media:hash algo="md5">1ff00bb5ee8466b4bbb8cb1c4ca51dfa</media:hash></media:content>
  </item>
  <item>
    <title><![CDATA[/XAMPP Windows/8.2.12/xampp-portable-windows-x64-8.2.12-0-VS16.7z]]></title>
    <link>https://sourceforge.net/projects/xampp/files/XAMPP%20Windows/8.2.12/xampp-portable-windows-x64-8.2.12-0-VS16.7z/download</link>
    <media:content url="x" filesize="1"><media:hash algo="md5">deadbeefdeadbeefdeadbeefdeadbeef</media:hash></media:content>
  </item>
  <item>
    <title><![CDATA[/XAMPP Windows/8.1.25/xampp-windows-x64-8.1.25-0-VS16-installer.exe]]></title>
    <link>https://sourceforge.net/projects/xampp/files/XAMPP%20Windows/8.1.25/xampp-windows-x64-8.1.25-0-VS16-installer.exe/download</link>
    <media:content url="x" filesize="1"><media:hash algo="md5">00000000000000000000000000000000</media:hash></media:content>
  </item>
  <item>
    <title><![CDATA[/XAMPP Windows/8.0.30/xampp-windows-x64-8.0.30-0-VS16.zip]]></title>
    <link>https://sourceforge.net/projects/xampp/files/XAMPP%20Windows/8.0.30/xampp-windows-x64-8.0.30-0-VS16.zip/download</link>
    <media:content url="x" filesize="150000000"><media:hash algo="md5">aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</media:hash></media:content>
  </item>
</channel></rss>"#;

    #[test]
    fn parses_only_plain_zip_entries() {
        let releases = parse_feed(SAMPLE_FEED).unwrap();
        let versions: Vec<_> = releases.iter().map(|r| r.version.as_str()).collect();
        // installer.exe and portable .7z entries must be filtered out.
        assert_eq!(
            versions,
            vec!["8.2.12", "8.0.30"],
            "newest first, exe/7z excluded"
        );
    }

    #[test]
    fn extracts_md5_size_and_canonical_download_url() {
        let releases = parse_feed(SAMPLE_FEED).unwrap();
        let r = releases.iter().find(|r| r.version == "8.2.12").unwrap();
        assert_eq!(r.zip_name, "xampp-windows-x64-8.2.12-0-VS16.zip");
        assert_eq!(
            r.download_url,
            "https://downloads.sourceforge.net/project/xampp/XAMPP%20Windows/8.2.12/xampp-windows-x64-8.2.12-0-VS16.zip"
        );
        assert_eq!(
            r.sourceforge_md5.as_deref(),
            Some("1ff00bb5ee8466b4bbb8cb1c4ca51dfa")
        );
        assert_eq!(r.size_bytes, Some(255789365));
    }

    #[test]
    fn empty_feed_yields_empty_list() {
        assert!(parse_feed("<rss><channel></channel></rss>")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn approve_requires_explicit_opt_in_when_feed_has_no_md5() {
        assert!(pin_approve_allowed(false, true, false).is_err());
        assert!(pin_approve_allowed(true, true, false).is_ok());
        assert!(pin_approve_allowed(false, true, true).is_ok());
        assert!(pin_approve_allowed(false, false, false).is_ok());
    }
}
