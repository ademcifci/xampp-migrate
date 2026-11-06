use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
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

    let body = response
        .text()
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
    pub pinned: bool,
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

pub fn pin_version(
    work_root: &Path,
    version: &str,
    approve: bool,
    allow_without_feed_md5: bool,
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
    match std::fs::remove_file(&archive_path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        result => result?,
    }
    crate::jobs::download_file(&found.download_url, &archive_path)?;

    let header = read_header(&archive_path, 8)?;
    if !release::is_zip_magic(&header) {
        return Err(MigrateError::Other(format!(
            "downloaded file is not a ZIP archive: {}",
            archive_path.display()
        )));
    }

    let archive_bytes = std::fs::metadata(&archive_path)?.len();
    let sha256 = sha256_file(&archive_path).map_err(MigrateError::from)?;

    let sourceforge_md5_matched = match &found.sourceforge_md5 {
        Some(expected_md5) => {
            let actual_md5 = md5_file(&archive_path).map_err(MigrateError::from)?;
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

    pin_approve_allowed(sourceforge_md5_matched, approve, allow_without_feed_md5)?;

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

    Ok(PinReport {
        version: found.version,
        archive_path,
        archive_bytes,
        sha256,
        sourceforge_md5_matched,
        pinned,
    })
}

fn read_header(path: &Path, len: usize) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; len];
    let n = file.read(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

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
