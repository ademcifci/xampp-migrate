//! Mailpit releases from GitHub: what is available, pinning one the app will
//! trust, and downloading, verifying and extracting it
//! (docs/SERVERS_AND_MAILPIT_PLAN.md §2.4).
//!
//! Trust model: GitHub computes a SHA-256 `digest` for every release asset
//! when it is uploaded and gives it in the release API. Pinning requires the
//! SHA-256 of the zip the app downloaded to equal that digest, and records
//! it (with the size) in `known-mailpit-releases.json` in the work folder.
//! Every later use hashes the zip again. This is the same trust level as the
//! SHA-256 PHP publishes; it needs no new accepted risk.
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

use super::layout::{EXE_NAME, MIN_VERSION};
use crate::component_version::ComponentVersion;
use crate::error::{MigrateError, Result};

pub const RELEASES_URL: &str = "https://api.github.com/repos/axllent/mailpit/releases?per_page=30";
const DOWNLOAD_BASE: &str = "https://github.com/axllent/mailpit/releases/download/";
/// The asset this app installs.
pub const ASSET_NAME: &str = "mailpit-windows-amd64.zip";
/// The only thing sent to identify this app. Nothing about the user.
pub const USER_AGENT: &str = "XAMPP-Toolbox";
const KNOWN_FILENAME: &str = "known-mailpit-releases.json";
const DOWNLOADS_DIR: &str = "mailpit-downloads";
const EXTRACTED_DIR: &str = "mailpit-staged";
/// The zip is about 11 MB.
pub const MAX_ZIP_BYTES: u64 = 40 * 1024 * 1024;
/// What the zip may declare once unpacked (mailpit.exe is about 35 MB).
const MAX_UNPACKED_BYTES: u64 = 200 * 1024 * 1024;
const MAX_ENTRIES: usize = 10;
/// The zip holds the program, and these when the release has them. Nothing
/// else is accepted.
const OPTIONAL_FILES: [&str; 2] = ["LICENSE", "README.md"];

/// A pinned release: the app downloads and installs only these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailpitRelease {
    /// `1.34.0`.
    pub version: String,
    pub zip_name: String,
    pub url: String,
    /// Lower-case hex; what GitHub's digest says.
    pub sha256: String,
    pub size: u64,
    pub pinned_at: String,
}

/// One release GitHub lists that this app could install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AvailableMailpit {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

/// What the app asks of the network, so tests can answer without it.
pub trait Net {
    fn get_text(&self, url: &str) -> Result<String>;
    /// Downloads to `dest`, refusing a body over `max_bytes`.
    fn download(&self, url: &str, dest: &Path, max_bytes: u64) -> Result<()>;
}

/// The real network: HTTPS only, bounded.
pub struct LiveNet;

impl Net for LiveNet {
    fn get_text(&self, url: &str) -> Result<String> {
        // download client: proxy wanted
        let client = reqwest::blocking::Client::builder()
            .https_only(true)
            .user_agent(USER_AGENT)
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        let response = client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .map_err(|e| MigrateError::Other(format!("couldn't reach {url}: {e}")))?;
        if !response.status().is_success() {
            return Err(MigrateError::Other(format!(
                "{url} returned HTTP {}",
                response.status()
            )));
        }
        crate::safety_io::read_text_limited(response, crate::safety_io::MAX_METADATA_BYTES)
            .map_err(|e| MigrateError::Other(format!("couldn't read {url}: {e}")))
    }

    fn download(&self, url: &str, dest: &Path, max_bytes: u64) -> Result<()> {
        crate::jobs::download_file_capped(url, dest, max_bytes)
    }
}

/// `1.34.0`: three plain numbers, nothing else, at least 1.34.0.
fn parse_version(text: &str) -> Option<ComponentVersion> {
    if text.contains('-') {
        return None;
    }
    ComponentVersion::parse_release(text)
}

fn meets_minimum(v: &ComponentVersion) -> bool {
    (v.major, v.minor, v.patch) >= MIN_VERSION
}

pub fn min_version_text() -> String {
    format!("{}.{}.{}", MIN_VERSION.0, MIN_VERSION.1, MIN_VERSION.2)
}

/// Where GitHub serves this version's zip.
pub fn zip_url(version: &str) -> String {
    format!("{DOWNLOAD_BASE}v{version}/{ASSET_NAME}")
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The hash in a `sha256:<64 hex>` digest.
pub fn parse_digest(digest: &str) -> Option<String> {
    let hash = digest.trim().strip_prefix("sha256:")?;
    is_sha256(hash).then(|| hash.to_ascii_lowercase())
}

/// The releases in GitHub's list that this app can install, newest first: a
/// `vX.Y.Z` tag at least 1.34.0, not a draft or pre-release, with a
/// `mailpit-windows-amd64.zip` asset that carries a `sha256:` digest and
/// lives at GitHub's own download address for that tag.
pub fn parse_releases(json: &str) -> Result<Vec<AvailableMailpit>> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| MigrateError::Other(format!("GitHub's release list isn't JSON ({e})")))?;
    let items = value
        .as_array()
        .ok_or_else(|| MigrateError::Other("GitHub's release list isn't a list".into()))?;
    let mut out: Vec<AvailableMailpit> = Vec::new();
    for item in items {
        if item["draft"].as_bool().unwrap_or(false) || item["prerelease"].as_bool().unwrap_or(false)
        {
            continue;
        }
        let Some(tag) = item["tag_name"].as_str() else {
            continue;
        };
        let Some(version) = tag.strip_prefix('v') else {
            continue;
        };
        let Some(parsed) = parse_version(version) else {
            continue;
        };
        if !meets_minimum(&parsed) {
            continue;
        }
        let Some(assets) = item["assets"].as_array() else {
            continue;
        };
        let Some(asset) = assets
            .iter()
            .find(|a| a["name"].as_str() == Some(ASSET_NAME))
        else {
            continue;
        };
        let Some(sha256) = asset["digest"].as_str().and_then(parse_digest) else {
            continue;
        };
        let url = zip_url(version);
        if asset["browser_download_url"].as_str() != Some(url.as_str()) {
            continue;
        }
        let Some(size) = asset["size"].as_u64().filter(|s| *s > 0) else {
            continue;
        };
        if out.iter().any(|r| r.version == version) {
            continue;
        }
        out.push(AvailableMailpit {
            version: version.to_owned(),
            url,
            sha256,
            size,
        });
    }
    out.sort_by_key(|r| std::cmp::Reverse(parse_version(&r.version)));
    Ok(out)
}

/// Fetches and parses GitHub's list.
pub fn fetch_available(net: &dyn Net) -> Result<Vec<AvailableMailpit>> {
    crate::jobs::report_progress("Reading Mailpit's release list from GitHub");
    parse_releases(&net.get_text(RELEASES_URL)?)
}

// ---- pins ------------------------------------------------------------------

pub fn known_releases_path(work: &Path) -> PathBuf {
    work.join(KNOWN_FILENAME)
}

pub fn load_pinned(work: &Path) -> Vec<MailpitRelease> {
    std::fs::read_to_string(known_releases_path(work))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The pins; empty only when there is no file. A damaged file is an error, so
/// writing a pin never replaces the others.
fn checked_pinned(work: &Path) -> Result<Vec<MailpitRelease>> {
    let path = known_releases_path(work);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(MigrateError::GateBlocked(format!(
                "{} can't be read ({e}); it was left as it is",
                path.display()
            )))
        }
    };
    serde_json::from_str(&text).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "{} is damaged ({e}); fix it or move it aside before pinning another Mailpit release. It was left as it is",
            path.display()
        ))
    })
}

pub fn save_pin(work: &Path, release: MailpitRelease) -> Result<()> {
    let mut pins = checked_pinned(work)?;
    pins.retain(|p| p.version != release.version);
    pins.push(release);
    pins.sort_by_key(|p| std::cmp::Reverse(parse_version(&p.version)));
    std::fs::create_dir_all(work)?;
    crate::safety_io::atomic_write(
        &known_releases_path(work),
        &serde_json::to_vec_pretty(&pins)?,
    )?;
    Ok(())
}

pub fn find_pinned(work: &Path, version: &str) -> Option<MailpitRelease> {
    let version = super::layout::normalize_version(version);
    load_pinned(work).into_iter().find(|p| p.version == version)
}

/// The newest pinned release.
pub fn newest_pinned(work: &Path) -> Option<MailpitRelease> {
    load_pinned(work)
        .into_iter()
        .max_by_key(|p| parse_version(&p.version))
}

#[derive(Debug, Clone, Serialize)]
pub struct MailpitPinReport {
    pub version: String,
    pub zip_name: String,
    pub archive_path: PathBuf,
    pub archive_bytes: u64,
    pub sha256: String,
    pub pinned: bool,
}

/// A version this app may pin: three numbers, at least 1.34.0.
fn check_pinnable(version: &str) -> Result<ComponentVersion> {
    let v = parse_version(version).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "{version:?} isn't a Mailpit version; use three numbers, like {}",
            min_version_text()
        ))
    })?;
    if !meets_minimum(&v) {
        return Err(MigrateError::GateBlocked(format!(
            "Mailpit {version} is older than {}, which fixes a crash that any program on this computer could cause; \
             it can't be pinned",
            min_version_text()
        )));
    }
    Ok(v)
}

/// Downloads `version`, checks it against the digest GitHub publishes, and
/// records the pin when `approve` is set. The download is kept in
/// `mailpit-downloads`, so [`download_and_extract_with`] doesn't fetch it
/// again.
pub fn pin_with(
    net: &dyn Net,
    work: &Path,
    version: &str,
    approve: bool,
) -> Result<MailpitPinReport> {
    let _operation =
        crate::work_root_guard::assert_independent_work_root_access(work, "pin a Mailpit release")?;
    let version = super::layout::normalize_version(version);
    check_pinnable(&version)?;
    let available = fetch_available(net)?;
    let Some(listed) = available.iter().find(|a| a.version == version) else {
        return Err(MigrateError::GateBlocked(format!(
            "GitHub doesn't list Mailpit {version} with a {ASSET_NAME} and a SHA-256 digest, so it can't be \
             pinned; nothing was pinned"
        )));
    };
    let release = MailpitRelease {
        version: listed.version.clone(),
        zip_name: ASSET_NAME.to_owned(),
        url: listed.url.clone(),
        sha256: listed.sha256.clone(),
        size: listed.size,
        pinned_at: chrono::Local::now().to_rfc3339(),
    };
    let archive_path = ensure_archive(net, work, &release)?;
    let archive_bytes = std::fs::metadata(&archive_path)?.len();
    if approve {
        save_pin(
            work,
            MailpitRelease {
                size: archive_bytes,
                ..release.clone()
            },
        )?;
    }
    Ok(MailpitPinReport {
        version: release.version,
        zip_name: release.zip_name,
        archive_path,
        archive_bytes,
        sha256: release.sha256,
        pinned: approve,
    })
}

/// [`pin_with`] over the real network.
pub fn pin_mailpit_release(work: &Path, version: &str, approve: bool) -> Result<MailpitPinReport> {
    pin_with(&LiveNet, work, version, approve)
}

// ---- download and extract --------------------------------------------------

pub fn archive_path(work: &Path, release: &MailpitRelease) -> PathBuf {
    work.join(DOWNLOADS_DIR)
        .join(format!("mailpit-{}-windows-amd64.zip", release.version))
}

/// A pin lives in a folder other programs can rewrite: it must name this
/// version's own zip, a real SHA-256, and GitHub's own address for that file.
fn check_release_shape(release: &MailpitRelease) -> Result<()> {
    let bad = |what: &str| {
        Err(MigrateError::GateBlocked(format!(
            "the pinned entry for Mailpit {} {what}; pin the release again",
            release.version
        )))
    };
    let Some(v) = parse_version(&release.version) else {
        return bad("has no valid version");
    };
    if !meets_minimum(&v) {
        return bad("is older than the minimum version");
    }
    if release.zip_name != ASSET_NAME {
        return bad("names an unexpected file");
    }
    if !is_sha256(&release.sha256) {
        return bad("has a SHA-256 that isn't one");
    }
    if release.url != zip_url(&release.version) {
        return bad("has a download address that isn't GitHub's own");
    }
    Ok(())
}

fn archive_matches(path: &Path, sha256: &str) -> Result<bool> {
    let mut header = [0u8; 4];
    let n = std::fs::File::open(path)?.read(&mut header)?;
    if !crate::release::is_zip_magic(&header[..n]) {
        return Ok(false);
    }
    crate::jobs::report_progress("Verifying the Mailpit download's SHA-256");
    Ok(crate::hash::sha256_file(path)?.eq_ignore_ascii_case(sha256))
}

/// The release's zip in `mailpit-downloads\`, downloading it if missing. Its
/// SHA-256 is checked every time. A cached file that doesn't match is deleted
/// and downloaded once more; a fresh download that doesn't match is deleted
/// and refused.
pub fn ensure_archive(net: &dyn Net, work: &Path, release: &MailpitRelease) -> Result<PathBuf> {
    check_release_shape(release)?;
    let path = archive_path(work, release);
    if path.is_file() {
        if archive_matches(&path, &release.sha256)? {
            return Ok(path);
        }
        std::fs::remove_file(&path)?;
    }
    net.download(&release.url, &path, MAX_ZIP_BYTES)?;
    if std::fs::metadata(&path)?.len() > MAX_ZIP_BYTES || !archive_matches(&path, &release.sha256)?
    {
        let _ = std::fs::remove_file(&path);
        return Err(MigrateError::GateBlocked(format!(
            "the downloaded Mailpit {} doesn't match GitHub's SHA-256 ({}); it was deleted",
            release.version, release.sha256
        )));
    }
    Ok(path)
}

pub fn extracted_dir(work: &Path, release: &MailpitRelease) -> PathBuf {
    work.join(EXTRACTED_DIR).join(&release.version)
}

#[derive(Debug, Clone, Serialize)]
pub struct MailpitExtract {
    pub version: String,
    /// `mailpit-staged\<version>`: holds `mailpit.exe` and the optional files.
    pub dir: PathBuf,
    pub exe: PathBuf,
    pub archive_path: PathBuf,
    pub sha256: String,
}

/// Refuses a zip that declares more entries or data than a Mailpit release
/// has.
fn check_zip_size(archive: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| MigrateError::Other(e.to_string()))?;
    if zip.len() > MAX_ENTRIES {
        return Err(MigrateError::GateBlocked(format!(
            "the Mailpit zip lists {} files, far more than a Mailpit release has; it wasn't extracted",
            zip.len()
        )));
    }
    let mut total: u64 = 0;
    for i in 0..zip.len() {
        total = total.saturating_add(
            zip.by_index_raw(i)
                .map_err(|e| MigrateError::Other(e.to_string()))?
                .size(),
        );
    }
    if total > MAX_UNPACKED_BYTES {
        return Err(MigrateError::GateBlocked(format!(
            "the Mailpit zip would unpack to {} MB, far more than a Mailpit release; it wasn't extracted",
            total / (1024 * 1024)
        )));
    }
    Ok(())
}

/// The extracted tree holds `mailpit.exe` (a Windows program) and nothing
/// but the optional licence and readme.
fn check_layout(dir: &Path) -> Result<()> {
    let mut names: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(MigrateError::GateBlocked(format!(
                "the Mailpit zip holds a folder ({}); a release is only files, so it wasn't used",
                entry.file_name().to_string_lossy()
            )));
        }
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    if !names.iter().any(|n| n.eq_ignore_ascii_case(EXE_NAME)) {
        return Err(MigrateError::GateBlocked(format!(
            "the Mailpit zip has no {EXE_NAME}; it wasn't used"
        )));
    }
    let unexpected: Vec<&String> = names
        .iter()
        .filter(|n| {
            !n.eq_ignore_ascii_case(EXE_NAME)
                && !OPTIONAL_FILES.iter().any(|o| n.eq_ignore_ascii_case(o))
        })
        .collect();
    if !unexpected.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "the Mailpit zip holds files that a release shouldn't ({}); it wasn't used",
            unexpected
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let mut header = [0u8; 2];
    let n = std::fs::File::open(dir.join(EXE_NAME))?.read(&mut header)?;
    if n < 2 || &header != b"MZ" {
        return Err(MigrateError::GateBlocked(format!(
            "{EXE_NAME} in the zip isn't a Windows program; it wasn't used"
        )));
    }
    Ok(())
}

/// Downloads (if needed), verifies, and extracts a pinned release to
/// `mailpit-staged\<version>` in the work folder, replacing an earlier
/// extraction. Extracts to a `.partial` folder first, so a failed or
/// cancelled run never leaves a half-filled folder under the final name.
/// The XAMPP folder is not touched.
pub fn download_and_extract_with(
    net: &dyn Net,
    work: &Path,
    release: &MailpitRelease,
) -> Result<MailpitExtract> {
    let _work = crate::safety_io::operation_lock(work)?;
    extract_pinned(net, work, release)
}

/// [`download_and_extract_with`] for a caller that already holds the work
/// folder's lock.
pub fn extract_pinned(
    net: &dyn Net,
    work: &Path,
    release: &MailpitRelease,
) -> Result<MailpitExtract> {
    let archive = ensure_archive(net, work, release)?;
    check_zip_size(&archive)?;
    let dest = extracted_dir(work, release);
    let mut tmp_name = dest.as_os_str().to_owned();
    tmp_name.push(".partial");
    let tmp = PathBuf::from(tmp_name);
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    std::fs::create_dir_all(&tmp)?;
    let extracted = crate::stage::extract_zip(&archive, &tmp).and_then(|()| check_layout(&tmp));
    if let Err(e) = extracted {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    // A virus scanner often still holds the freshly written files, which
    // makes the first rename fail with "access denied"; wait and retry.
    crate::component_swap::rename_with_retry(&tmp, &dest, std::time::Duration::from_secs(30))?;
    Ok(MailpitExtract {
        version: release.version.clone(),
        exe: dest.join(EXE_NAME),
        dir: dest,
        archive_path: archive,
        sha256: release.sha256.clone(),
    })
}

pub fn download_and_extract(work: &Path, release: &MailpitRelease) -> Result<MailpitExtract> {
    download_and_extract_with(&LiveNet, work, release)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io::Write;

    pub fn temp_work(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mailpit-rel-{tag}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn sha256_hex(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    /// A Mailpit zip with the given (name, content) entries.
    pub fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in files {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    pub fn good_zip() -> Vec<u8> {
        make_zip(&[
            ("mailpit.exe", b"MZ fake mailpit program"),
            ("LICENSE", b"MIT"),
            ("README.md", b"# Mailpit"),
        ])
    }

    /// GitHub's list with the given (tag, prerelease, digest) releases.
    pub fn listing(entries: &[(&str, bool, Option<String>)]) -> String {
        let items: Vec<serde_json::Value> = entries
            .iter()
            .map(|(tag, pre, digest)| {
                let mut asset = serde_json::json!({
                    "name": ASSET_NAME,
                    "size": 11288840,
                    "browser_download_url": format!("{DOWNLOAD_BASE}{tag}/{ASSET_NAME}"),
                });
                if let Some(d) = digest {
                    asset["digest"] = serde_json::Value::String(d.clone());
                }
                serde_json::json!({
                    "tag_name": tag,
                    "draft": false,
                    "prerelease": pre,
                    "assets": [
                        {"name": "mailpit-linux-amd64.tar.gz", "size": 5, "digest": "sha256:00",
                         "browser_download_url": "https://example.test/x"},
                        asset
                    ],
                })
            })
            .collect();
        serde_json::to_string(&items).unwrap()
    }

    /// Serves canned responses and records every URL asked for.
    #[derive(Default)]
    pub struct FakeNet {
        pub texts: HashMap<String, std::result::Result<String, String>>,
        pub files: HashMap<String, Vec<u8>>,
        pub asked: RefCell<Vec<String>>,
    }

    impl Net for FakeNet {
        fn get_text(&self, url: &str) -> Result<String> {
            self.asked.borrow_mut().push(url.to_owned());
            match self.texts.get(url) {
                Some(Ok(t)) => Ok(t.clone()),
                Some(Err(e)) => Err(MigrateError::Other(e.clone())),
                None => Err(MigrateError::Other(format!("{url} returned HTTP 404"))),
            }
        }
        fn download(&self, url: &str, dest: &Path, max_bytes: u64) -> Result<()> {
            self.asked.borrow_mut().push(url.to_owned());
            let bytes = self
                .files
                .get(url)
                .ok_or_else(|| MigrateError::Other(format!("download HTTP 404 for {url}")))?;
            assert_eq!(max_bytes, MAX_ZIP_BYTES, "the 40 MiB cap is always passed");
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(dest, bytes).unwrap();
            Ok(())
        }
    }

    /// A net that lists and serves `version` with `zip`, whose digest is
    /// `digest_of` (so a wrong one can be served).
    pub fn net_for(version: &str, zip: &[u8], digest_of: &[u8]) -> FakeNet {
        let mut net = FakeNet::default();
        net.texts.insert(
            RELEASES_URL.to_owned(),
            Ok(listing(&[(
                &format!("v{version}"),
                false,
                Some(format!("sha256:{}", sha256_hex(digest_of))),
            )])),
        );
        net.files.insert(zip_url(version), zip.to_vec());
        net
    }

    #[test]
    fn listing_keeps_stable_releases_at_or_above_the_minimum_with_a_digest() {
        let digest = Some(format!("sha256:{}", "ab".repeat(32)));
        let json = listing(&[
            ("v1.35.0", false, digest.clone()),
            ("v1.34.0", false, digest.clone()),
            ("v1.33.9", false, digest.clone()),
            ("v1.36.0-rc1", false, digest.clone()),
            ("v1.37.0", true, digest.clone()),
            ("v1.38.0", false, None),
            ("v1.39.0", false, Some("sha256:nothex".into())),
            ("1.40.0", false, digest.clone()),
        ]);
        let got = parse_releases(&json).unwrap();
        let versions: Vec<&str> = got.iter().map(|r| r.version.as_str()).collect();
        assert_eq!(versions, vec!["1.35.0", "1.34.0"]);
        assert_eq!(got[0].sha256, "ab".repeat(32));
        assert_eq!(
            got[0].url,
            "https://github.com/axllent/mailpit/releases/download/v1.35.0/mailpit-windows-amd64.zip"
        );
    }

    #[test]
    fn a_digest_names_sha256_only() {
        assert_eq!(
            parse_digest(&format!("sha256:{}", "AB".repeat(32))),
            Some("ab".repeat(32))
        );
        assert_eq!(parse_digest(&format!("sha512:{}", "ab".repeat(32))), None);
        assert_eq!(parse_digest("sha256:abc"), None);
        assert_eq!(parse_digest(&"ab".repeat(32)), None);
    }

    #[test]
    fn an_asset_served_from_another_address_is_not_listed() {
        let mut v: serde_json::Value = serde_json::from_str(&listing(&[(
            "v1.34.0",
            false,
            Some(format!("sha256:{}", "ab".repeat(32))),
        )]))
        .unwrap();
        v[0]["assets"][1]["browser_download_url"] =
            "https://evil.example/mailpit-windows-amd64.zip".into();
        assert!(parse_releases(&v.to_string()).unwrap().is_empty());
    }

    #[test]
    fn garbage_is_an_error_not_an_empty_list() {
        assert!(parse_releases("<html>").is_err());
        assert!(parse_releases("{}").is_err());
    }

    #[test]
    fn pinning_checks_the_digest_records_the_pin_and_keeps_the_zip() {
        let work = temp_work("pin");
        let zip = good_zip();
        let net = net_for("1.34.0", &zip, &zip);
        let report = pin_with(&net, &work, "1.34.0", true).unwrap();
        assert!(report.pinned);
        assert_eq!(report.sha256, sha256_hex(&zip));
        assert!(report.archive_path.is_file());
        let pin = find_pinned(&work, "v1.34.0").unwrap();
        assert_eq!(pin.size, zip.len() as u64);
        assert_eq!(pin.zip_name, ASSET_NAME);
        assert_eq!(pin.sha256, sha256_hex(&zip));
        // The listing asked GitHub with HTTPS only.
        assert!(net.asked.borrow().iter().all(|u| u.starts_with("https://")));
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn without_approve_it_downloads_and_verifies_but_pins_nothing() {
        let work = temp_work("noapprove");
        let zip = good_zip();
        let net = net_for("1.34.0", &zip, &zip);
        let report = pin_with(&net, &work, "1.34.0", false).unwrap();
        assert!(!report.pinned);
        assert!(load_pinned(&work).is_empty());
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn a_digest_mismatch_is_refused_and_the_download_deleted() {
        let work = temp_work("mismatch");
        let zip = good_zip();
        let net = net_for("1.34.0", &zip, b"some other file");
        let err = pin_with(&net, &work, "1.34.0", true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("doesn't match"), "{err}");
        assert!(load_pinned(&work).is_empty());
        let partial = work.join(DOWNLOADS_DIR);
        assert!(
            !partial.exists() || std::fs::read_dir(partial).unwrap().next().is_none(),
            "the bad download was kept"
        );
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn a_version_below_the_minimum_is_refused_before_any_network_use() {
        let work = temp_work("old");
        let net = FakeNet::default();
        let err = pin_with(&net, &work, "1.33.0", true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("older than 1.34.0"), "{err}");
        assert!(net.asked.borrow().is_empty());
        for odd in ["1.34", "1.34.0-rc1", "latest", ""] {
            assert!(pin_with(&net, &work, odd, true).is_err());
        }
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn a_version_github_doesnt_list_cant_be_pinned() {
        let work = temp_work("unlisted");
        let zip = good_zip();
        let net = net_for("1.34.0", &zip, &zip);
        let err = pin_with(&net, &work, "1.99.0", true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("doesn't list"), "{err}");
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn a_pin_is_verified_again_on_every_use() {
        let work = temp_work("reverify");
        let zip = good_zip();
        let net = net_for("1.34.0", &zip, &zip);
        pin_with(&net, &work, "1.34.0", true).unwrap();
        let release = find_pinned(&work, "1.34.0").unwrap();
        // Tamper with the kept zip: it is deleted and fetched again.
        std::fs::write(archive_path(&work, &release), b"PK\x03\x04 tampered").unwrap();
        let before = net.asked.borrow().len();
        let path = ensure_archive(&net, &work, &release).unwrap();
        assert_eq!(crate::hash::sha256_file(&path).unwrap(), release.sha256);
        assert_eq!(net.asked.borrow().len(), before + 1);
        // An intact one isn't fetched again.
        ensure_archive(&net, &work, &release).unwrap();
        assert_eq!(net.asked.borrow().len(), before + 1);
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn a_tampered_pin_file_is_refused() {
        let work = temp_work("tamper");
        let zip = good_zip();
        let net = net_for("1.34.0", &zip, &zip);
        pin_with(&net, &work, "1.34.0", true).unwrap();
        let good = find_pinned(&work, "1.34.0").unwrap();
        for bad in [
            MailpitRelease {
                url: "https://evil.example/mailpit-windows-amd64.zip".into(),
                ..good.clone()
            },
            MailpitRelease {
                sha256: "zz".repeat(32),
                ..good.clone()
            },
            MailpitRelease {
                zip_name: "other.zip".into(),
                ..good.clone()
            },
            MailpitRelease {
                version: "1.33.0".into(),
                url: zip_url("1.33.0"),
                ..good.clone()
            },
        ] {
            assert!(
                ensure_archive(&net, &work, &bad).is_err(),
                "{bad:?} was accepted"
            );
        }
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn extraction_stages_the_program_and_the_optional_files() {
        let work = temp_work("extract");
        let zip = good_zip();
        let net = net_for("1.34.0", &zip, &zip);
        pin_with(&net, &work, "1.34.0", true).unwrap();
        let release = find_pinned(&work, "1.34.0").unwrap();
        let out = download_and_extract_with(&net, &work, &release).unwrap();
        assert_eq!(out.dir, work.join("mailpit-staged").join("1.34.0"));
        assert!(out.exe.is_file());
        assert!(out.dir.join("LICENSE").is_file());
        assert!(!work.join("mailpit-staged").join("1.34.0.partial").exists());
        // A second extraction replaces the first.
        download_and_extract_with(&net, &work, &release).unwrap();
        let _ = std::fs::remove_dir_all(&work);
    }

    fn extract_error(files: &[(&str, &[u8])]) -> String {
        let work = temp_work("badzip");
        let zip = make_zip(files);
        let net = net_for("1.34.0", &zip, &zip);
        pin_with(&net, &work, "1.34.0", true).unwrap();
        let release = find_pinned(&work, "1.34.0").unwrap();
        let err = download_and_extract_with(&net, &work, &release)
            .unwrap_err()
            .to_string();
        assert!(!extracted_dir(&work, &release).exists());
        assert!(!work.join("mailpit-staged").join("1.34.0.partial").exists());
        let _ = std::fs::remove_dir_all(&work);
        err
    }

    #[test]
    fn a_zip_with_anything_unexpected_is_refused() {
        let err = extract_error(&[("mailpit.exe", b"MZ x"), ("evil.dll", b"MZ")]);
        assert!(err.contains("evil.dll"), "{err}");
        let err = extract_error(&[("LICENSE", b"MIT")]);
        assert!(err.contains("no mailpit.exe"), "{err}");
        let err = extract_error(&[("mailpit.exe", b"not a program")]);
        assert!(err.contains("isn't a Windows program"), "{err}");
        let err = extract_error(&[("mailpit.exe", b"MZ x"), ("sub/readme.txt", b"x")]);
        assert!(err.contains("folder") || err.contains("sub"), "{err}");
    }

    #[test]
    fn a_zip_that_escapes_its_folder_is_refused() {
        let err = extract_error(&[("mailpit.exe", b"MZ x"), ("../evil.exe", b"MZ")]);
        assert!(!err.is_empty());
    }

    #[test]
    fn a_zip_with_too_many_entries_is_refused() {
        let names: Vec<String> = (0..12).map(|i| format!("f{i}.txt")).collect();
        let mut files: Vec<(&str, &[u8])> = vec![("mailpit.exe", b"MZ x")];
        for n in &names {
            files.push((n.as_str(), b"x"));
        }
        let err = extract_error(&files);
        assert!(err.contains("far more"), "{err}");
    }

    #[test]
    fn only_the_user_agent_identifies_the_app() {
        assert_eq!(USER_AGENT, "XAMPP-Toolbox");
        assert!(RELEASES_URL.starts_with("https://api.github.com/repos/axllent/mailpit/"));
        assert!(RELEASES_URL.contains("per_page=30"));
    }
}
