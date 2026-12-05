//! MariaDB builds from mariadb.org: what's available, pinning one the app will
//! trust, and downloading, verifying and extracting it (plan §5.2, M2).
//!
//! Trust model (M0, plan §0.1): the REST API publishes a SHA-256 for every
//! file of every release, and archive.mariadb.org publishes `sha256sums.txt`
//! next to each release's Windows packages. Pinning requires the two to agree
//! and the download to match them; the hash is then recorded in
//! `known-mariadb-releases.json` in the work folder and checked again on
//! every later use. Unlike PHP, older patch releases keep both hashes, so any
//! general-availability release of a supported long-term line can be pinned.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::support::{self, LineSupport, SupportStatus};
use super::MariaDbVersion;
use crate::error::{MigrateError, Result};

const REST_API_URL: &str = "https://downloads.mariadb.org/rest-api/mariadb/";
const ARCHIVE_URL: &str = "https://archive.mariadb.org/";
/// Redirects to a third-party HTTPS mirror; the pinned hash is what's trusted.
const MIRROR_URL: &str = "https://mirror.mariadb.org/";

const KNOWN_RELEASES_FILENAME: &str = "known-mariadb-releases.json";
const DOWNLOADS_DIR: &str = "mariadb-downloads";
const EXTRACTED_DIR: &str = "mariadb-staged";

/// What the service, XAMPP's control panel, this app and the switch run from
/// the new `bin` (M0: every long-term line still ships the `mysql*` names).
pub const REQUIRED_FILES: &[&str] = &[
    "bin/mysqld.exe",
    "bin/mysql.exe",
    "bin/mysqldump.exe",
    "bin/mysqladmin.exe",
    "bin/mariadb-upgrade.exe",
    "bin/mariadb-check.exe",
    "share/english/errmsg.sys",
];

/// A pinned build: the app downloads and installs only these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MariaDbRelease {
    pub version: String,
    pub zip_name: String,
    /// Tried in order: archive.mariadb.org, then the mirror redirector.
    pub download_urls: Vec<String>,
    pub expected_sha256: String,
    #[serde(default)]
    pub zip_size_bytes: Option<u64>,
    #[serde(default)]
    pub release_date: Option<NaiveDate>,
}

impl MariaDbRelease {
    pub fn mariadb_version(&self) -> Option<MariaDbVersion> {
        MariaDbVersion::parse_release(&self.version)
    }
}

/// A general-availability release of a line, with its published hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AvailableRelease {
    pub version: String,
    pub release_date: Option<NaiveDate>,
    pub zip_name: String,
    pub published_sha256: String,
}

// --- REST API shapes -------------------------------------------------------

#[derive(Deserialize)]
struct MajorReleases {
    major_releases: Vec<MajorRelease>,
}

#[derive(Deserialize)]
struct MajorRelease {
    release_id: String,
    release_status: String,
    #[serde(default)]
    release_support_type: Option<String>,
    #[serde(default)]
    release_eol_date: Option<NaiveDate>,
}

#[derive(Deserialize)]
struct LineReleases {
    releases: BTreeMap<String, ReleaseEntry>,
}

#[derive(Deserialize)]
struct ReleaseEntry {
    release_name: String,
    #[serde(default)]
    date_of_release: Option<NaiveDate>,
    #[serde(default)]
    files: Vec<FileEntry>,
}

#[derive(Deserialize)]
struct FileEntry {
    file_name: String,
    /// Folder entries such as `yum/` have null checksums.
    #[serde(default)]
    checksum: Option<BTreeMap<String, Option<String>>>,
}

/// Stable long-term lines and their end-of-life dates, from the API's line
/// list. Rolling, RC and preview lines are left out.
pub fn parse_supported_lines(text: &str, recorded: NaiveDate) -> Result<Vec<LineSupport>> {
    let parsed: MajorReleases = serde_json::from_str(text)?;
    Ok(parsed
        .major_releases
        .into_iter()
        .filter(|r| {
            r.release_status == "Stable"
                && r.release_support_type.as_deref() == Some("Long Term Support")
        })
        .filter_map(|r| {
            Some(LineSupport {
                line: r.release_id,
                end_of_life: r.release_eol_date?,
                source_url: Some(REST_API_URL.into()),
                recorded,
            })
        })
        .collect())
}

/// General-availability Windows x64 zips of one line, newest first. Releases
/// named "RC", "Preview", "Alpha" or "Beta" are left out, as are releases
/// without a published SHA-256 for their zip.
pub fn parse_line_releases(text: &str) -> Result<Vec<AvailableRelease>> {
    let parsed: LineReleases = serde_json::from_str(text)?;
    let mut out: Vec<AvailableRelease> = parsed
        .releases
        .into_iter()
        .filter(|(_, r)| {
            let name = r.release_name.to_ascii_lowercase();
            !["rc", "preview", "alpha", "beta"]
                .iter()
                .any(|tag| name.split_whitespace().any(|w| w == *tag))
        })
        .filter_map(|(version, r)| {
            MariaDbVersion::parse_release(&version)?;
            let zip_name = format!("mariadb-{version}-winx64.zip");
            let file = r.files.iter().find(|f| f.file_name == zip_name)?;
            let sha = file
                .checksum
                .as_ref()?
                .get("sha256sum")?
                .as_deref()?
                .to_ascii_lowercase();
            (sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then_some(
                AvailableRelease {
                    version,
                    release_date: r.date_of_release,
                    zip_name,
                    published_sha256: sha,
                },
            )
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(MariaDbVersion::parse_release(&r.version)));
    Ok(out)
}

/// `<sha256>  ./<file name>` lines, as in archive.mariadb.org's `sha256sums.txt`.
pub fn parse_sha256sums(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (hash, name) = line.trim().split_once(char::is_whitespace)?;
            let name = name.trim().trim_start_matches('*').trim_start_matches("./");
            (hash.len() == 64).then(|| (name.to_string(), hash.to_ascii_lowercase()))
        })
        .collect()
}

fn http_get_text(url: &str) -> Result<String> {
    // download client: proxy wanted
    let client = reqwest::blocking::Client::builder()
        // Release lists and hashes vouch for downloads: never over HTTP,
        // redirects included.
        .https_only(true)
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    let response = client
        .get(url)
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

fn fetch_line_releases(line: &str) -> Result<Vec<AvailableRelease>> {
    parse_line_releases(&http_get_text(&format!("{REST_API_URL}{line}/"))?)
}

// --- Listing -------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct LineChoice {
    pub line: String,
    pub end_of_life: NaiveDate,
    /// Newest general-availability release; known only after an online list.
    pub latest: Option<String>,
    pub latest_date: Option<NaiveDate>,
    /// Pinned versions of this line, newest first.
    pub pinned: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReleaseChoices {
    pub online: bool,
    /// The newest `recorded` date of the support data used.
    pub support_recorded: NaiveDate,
    /// The online list wrote mariadb.org's current line data to
    /// `mariadb-support.json`.
    pub support_refreshed: bool,
    pub lines: Vec<LineChoice>,
}

/// Supported long-term lines with their pins. Online, it also asks mariadb.org
/// for each line's newest release and refreshes the support table's override
/// file with the API's end-of-life dates.
pub fn choices(work_root: &Path, online: bool) -> Result<ReleaseChoices> {
    let today = chrono::Local::now().date_naive();
    let mut support_refreshed = false;
    if online {
        let lines = parse_supported_lines(&http_get_text(REST_API_URL)?, today)?;
        if lines.is_empty() {
            return Err(MigrateError::Other(
                "mariadb.org listed no stable long-term lines".into(),
            ));
        }
        save_support_override(work_root, lines)?;
        support_refreshed = true;
    }
    let table = support::load_support(work_root);
    let pins = load_pinned(work_root);
    let mut lines = Vec::new();
    for entry in table.iter().filter(|e| today <= e.end_of_life) {
        let mut pinned: Vec<_> = pins
            .iter()
            .filter(|p| p.mariadb_version().is_some_and(|v| v.line() == entry.line))
            .map(|p| p.version.clone())
            .collect();
        pinned.sort_by_key(|v| std::cmp::Reverse(MariaDbVersion::parse_release(v)));
        let newest = if online {
            fetch_line_releases(&entry.line)?.into_iter().next()
        } else {
            None
        };
        lines.push(LineChoice {
            line: entry.line.clone(),
            end_of_life: entry.end_of_life,
            latest: newest.as_ref().map(|r| r.version.clone()),
            latest_date: newest.and_then(|r| r.release_date),
            pinned,
        });
    }
    lines.sort_by_key(|l| line_key(&l.line));
    Ok(ReleaseChoices {
        online,
        support_recorded: table.iter().map(|e| e.recorded).max().unwrap_or(today),
        support_refreshed,
        lines,
    })
}

/// Replaces the override file's entries for the lines given; other entries
/// (a user's own corrections for ended lines) are kept.
fn save_support_override(work_root: &Path, fresh: Vec<LineSupport>) -> Result<()> {
    let path = support::support_override_path(work_root);
    let mut entries: Vec<LineSupport> = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| {
            MigrateError::GateBlocked(format!(
                "{} is damaged ({e}); fix it or move it aside before refreshing MariaDB's support data. It was left as it is",
                path.display()
            ))
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            return Err(MigrateError::GateBlocked(format!(
                "{} can't be read ({e}); it was left as it is",
                path.display()
            )))
        }
    };
    entries.retain(|e| !fresh.iter().any(|f| f.line == e.line));
    entries.extend(fresh);
    entries.sort_by_key(|e| line_key(&e.line));
    std::fs::create_dir_all(work_root)?;
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&entries)?)?;
    Ok(())
}

fn line_key(line: &str) -> (u32, u32) {
    let (major, minor) = line.split_once('.').unwrap_or((line, "0"));
    (major.parse().unwrap_or(0), minor.parse().unwrap_or(0))
}

// --- Pinning -------------------------------------------------------------

/// A line (`10.11`) means its newest general-availability release; a version
/// (`10.11.18`) must be a general-availability release of that line.
pub fn select_release<'a>(
    available: &'a [AvailableRelease],
    requested: &str,
) -> Result<&'a AvailableRelease> {
    let requested = requested.trim();
    if MariaDbVersion::parse_release(requested).is_none() {
        return available.first().ok_or_else(|| {
            MigrateError::GateBlocked(format!(
                "mariadb.org lists no general-availability Windows zip for MariaDB {requested}"
            ))
        });
    }
    available.iter().find(|r| r.version == requested).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "MariaDB {requested} isn't a general-availability release with a published Windows zip and SHA-256"
        ))
    })
}

/// The line `requested` names (`10.11` or `10.11.18` → `10.11`).
fn requested_line(requested: &str) -> Result<String> {
    let requested = requested.trim();
    if let Some(v) = MariaDbVersion::parse_release(requested) {
        return Ok(v.line());
    }
    let (major, minor) = requested.split_once('.').unwrap_or(("", ""));
    if !major.is_empty()
        && !minor.is_empty()
        && format!("{major}{minor}")
            .bytes()
            .all(|b| b.is_ascii_digit())
    {
        return Ok(requested.to_owned());
    }
    Err(MigrateError::Other(format!(
        "'{requested}' is neither a MariaDB line (e.g. 10.11) nor a version (e.g. 10.11.19)"
    )))
}

/// Only supported long-term lines are installed: an ended line gets no
/// security fixes, and rolling/preview lines aren't offered at all.
fn refuse_unsupported_line(line: &str, table: &[LineSupport], today: NaiveDate) -> Result<()> {
    let probe = MariaDbVersion::parse_release(&format!("{line}.0"))
        .ok_or_else(|| MigrateError::Other(format!("unreadable MariaDB line {line}")))?;
    match support::assess(&probe, table, today) {
        SupportStatus::Supported { .. } => Ok(()),
        SupportStatus::EndOfLife { ended, .. } => Err(MigrateError::GateBlocked(format!(
            "MariaDB {line} stopped getting security fixes on {ended}; pin a supported long-term line instead"
        ))),
        SupportStatus::UnknownLine { .. } => Err(MigrateError::GateBlocked(format!(
            "MariaDB {line} isn't a supported long-term line; only those can be installed"
        ))),
    }
}

fn check_published_hashes_agree(
    release: &AvailableRelease,
    sums: &BTreeMap<String, String>,
) -> Result<()> {
    match sums.get(&release.zip_name) {
        Some(h) if *h == release.published_sha256 => Ok(()),
        Some(h) => Err(MigrateError::GateBlocked(format!(
            "mariadb.org publishes two different SHA-256 hashes for {} (REST API {}, sha256sums.txt {h}); refusing to pin",
            release.zip_name, release.published_sha256
        ))),
        None => Err(MigrateError::GateBlocked(format!(
            "sha256sums.txt on archive.mariadb.org doesn't list {}; refusing to pin on one published hash",
            release.zip_name
        ))),
    }
}

pub fn known_releases_path(work_root: &Path) -> PathBuf {
    work_root.join(KNOWN_RELEASES_FILENAME)
}

pub fn load_pinned(work_root: &Path) -> Vec<MariaDbRelease> {
    std::fs::read_to_string(known_releases_path(work_root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The pins; empty only when there is no file. A file that can't be read or
/// parsed is an error, so writing a pin never replaces the operator's others.
fn checked_pinned(work_root: &Path) -> Result<Vec<MariaDbRelease>> {
    let path = known_releases_path(work_root);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(MigrateError::GateBlocked(format!(
                "{} can't be read ({e}); it was left as it is",
                path.display()
            )))
        }
    };
    serde_json::from_str::<Vec<MariaDbRelease>>(&text).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "{} is damaged ({e}); fix it or move it aside before pinning another MariaDB release. It was left as it is",
            path.display()
        ))
    })
}

/// Adds or replaces (by version) a pin.
pub fn save_pin(work_root: &Path, release: MariaDbRelease) -> Result<()> {
    let mut pins = checked_pinned(work_root)?;
    pins.retain(|p| p.version != release.version);
    pins.push(release);
    pins.sort_by_key(|p| std::cmp::Reverse(p.mariadb_version()));
    std::fs::create_dir_all(work_root)?;
    crate::safety_io::atomic_write(
        &known_releases_path(work_root),
        &serde_json::to_vec_pretty(&pins)?,
    )?;
    Ok(())
}

/// A pinned release by exact version (`10.11.19`) or line (`10.11`, newest pinned).
pub fn find_pinned(work_root: &Path, requested: &str) -> Option<MariaDbRelease> {
    let requested = requested.trim();
    let pins = load_pinned(work_root);
    if MariaDbVersion::parse_release(requested).is_some() {
        return pins.into_iter().find(|p| p.version == requested);
    }
    pins.into_iter()
        .filter(|p| p.mariadb_version().is_some_and(|v| v.line() == requested))
        .max_by_key(|p| p.mariadb_version())
}

#[derive(Debug, Clone, Serialize)]
pub struct PinReport {
    pub version: String,
    pub zip_name: String,
    pub archive_path: PathBuf,
    pub archive_bytes: u64,
    pub sha256: String,
    pub pinned: bool,
}

fn release_for(available: &AvailableRelease) -> MariaDbRelease {
    let dir = format!(
        "mariadb-{}/winx64-packages/{}",
        available.version, available.zip_name
    );
    MariaDbRelease {
        version: available.version.clone(),
        zip_name: available.zip_name.clone(),
        download_urls: vec![format!("{ARCHIVE_URL}{dir}"), format!("{MIRROR_URL}{dir}")],
        expected_sha256: available.published_sha256.clone(),
        zip_size_bytes: None,
        release_date: available.release_date,
    }
}

/// Downloads the release `requested` names, checks it against both published
/// SHA-256 sources, and records the pin when `approve` is set. The download
/// is kept, so `download_and_extract` doesn't fetch it again.
pub fn pin(work_root: &Path, requested: &str, approve: bool) -> Result<PinReport> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work_root,
        "pin a MariaDB release",
    )?;
    let line = requested_line(requested)?;
    refuse_unsupported_line(
        &line,
        &support::load_support(work_root),
        chrono::Local::now().date_naive(),
    )?;
    let available = fetch_line_releases(&line)?;
    let chosen = select_release(&available, requested)?.clone();
    let sums = parse_sha256sums(&http_get_text(&format!(
        "{ARCHIVE_URL}mariadb-{}/winx64-packages/sha256sums.txt",
        chosen.version
    ))?);
    check_published_hashes_agree(&chosen, &sums)?;
    let release = release_for(&chosen);
    let archive_path = ensure_archive(work_root, &release)?;
    let archive_bytes = std::fs::metadata(&archive_path)?.len();
    if approve {
        save_pin(
            work_root,
            MariaDbRelease {
                zip_size_bytes: Some(archive_bytes),
                ..release.clone()
            },
        )?;
    }
    Ok(PinReport {
        version: release.version,
        zip_name: release.zip_name,
        archive_path,
        archive_bytes,
        sha256: release.expected_sha256,
        pinned: approve,
    })
}

// --- Download and extraction ---------------------------------------------

pub fn archive_path(work_root: &Path, release: &MariaDbRelease) -> PathBuf {
    work_root.join(DOWNLOADS_DIR).join(&release.zip_name)
}

/// The release's zip in `mariadb-downloads\`, downloading it if missing. Its
/// SHA-256 is checked every time. A cached file that doesn't match is deleted
/// and downloaded once more; a fresh download that doesn't match is deleted
/// and refused.
pub fn ensure_archive(work_root: &Path, release: &MariaDbRelease) -> Result<PathBuf> {
    if !is_safe_zip_name(&release.zip_name, &release.version) {
        return Err(MigrateError::GateBlocked(format!(
            "unexpected MariaDB archive name: {}",
            release.zip_name
        )));
    }
    let dir = format!(
        "mariadb-{}/winx64-packages/{}",
        release.version, release.zip_name
    );
    let allowed = [format!("{ARCHIVE_URL}{dir}"), format!("{MIRROR_URL}{dir}")];
    if release.download_urls.is_empty()
        || release
            .download_urls
            .iter()
            .any(|url| !allowed.contains(url))
        || release.expected_sha256.len() != 64
        || !release
            .expected_sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
    {
        return Err(MigrateError::GateBlocked(
            "invalid MariaDB release download URL or SHA-256".into(),
        ));
    }
    let path = archive_path(work_root, release);
    if path.is_file() {
        if archive_matches(&path, &release.expected_sha256)? {
            return Ok(path);
        }
        std::fs::remove_file(&path)?;
    }
    download_from_any(&release.download_urls, &path)?;
    if !archive_matches(&path, &release.expected_sha256)? {
        let _ = std::fs::remove_file(&path);
        return Err(MigrateError::GateBlocked(format!(
            "the downloaded {} doesn't match its pinned SHA-256 ({}); it was deleted",
            release.zip_name, release.expected_sha256
        )));
    }
    Ok(path)
}

/// Exactly `mariadb-<version>-winx64.zip`, so it can't point outside the
/// downloads folder or name another package.
fn is_safe_zip_name(name: &str, version: &str) -> bool {
    MariaDbVersion::parse_release(version).is_some()
        && name == format!("mariadb-{version}-winx64.zip")
}

fn archive_matches(path: &Path, expected_sha256: &str) -> Result<bool> {
    let mut header = [0u8; 4];
    let n = std::fs::File::open(path)?.read(&mut header)?;
    if !crate::release::is_zip_magic(&header[..n]) {
        return Ok(false);
    }
    crate::jobs::report_progress("Verifying the MariaDB download's SHA-256");
    Ok(crate::hash::sha256_file(path)?.eq_ignore_ascii_case(expected_sha256))
}

fn download_from_any(urls: &[String], dest: &Path) -> Result<()> {
    let mut errors = Vec::new();
    for url in urls.iter().filter(|u| u.starts_with("https://")) {
        match crate::jobs::download_file(url, dest) {
            Ok(()) => return Ok(()),
            Err(MigrateError::Cancelled) => return Err(MigrateError::Cancelled),
            Err(e) => errors.push(format!("{url}: {e}")),
        }
    }
    if errors.is_empty() {
        return Err(MigrateError::GateBlocked(
            "no HTTPS download address is recorded for this release".into(),
        ));
    }
    Err(MigrateError::Other(format!(
        "download failed: {}",
        errors.join("; ")
    )))
}

pub fn extracted_dir(work_root: &Path, release: &MariaDbRelease) -> PathBuf {
    work_root
        .join(EXTRACTED_DIR)
        .join(format!("mariadb-{}", release.version))
}

/// Downloads (if needed), verifies, and extracts a pinned release to
/// `mariadb-staged\mariadb-<version>` in the work folder, unwrapping the zip's
/// single top folder and replacing an earlier extraction of the same version.
/// Extracts to a temporary folder first, so a failed or cancelled extraction
/// never leaves a half-filled folder under the final name. Production is not
/// touched.
pub fn download_and_extract(work_root: &Path, release: &MariaDbRelease) -> Result<PathBuf> {
    let _work = crate::safety_io::operation_lock(work_root)?;
    let archive = ensure_archive(work_root, release)?;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&archive)?)
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    let mut unpacked = 0u64;
    for i in 0..zip.len() {
        crate::jobs::check_cancelled()?;
        unpacked = unpacked.saturating_add(
            zip.by_index(i)
                .map_err(|e| MigrateError::Other(e.to_string()))?
                .size(),
        );
    }
    drop(zip);
    crate::disk::require_free_space(
        work_root,
        unpacked.saturating_add(256 << 20),
        "extracting MariaDB",
    )?;
    let dest = extracted_dir(work_root, release);
    let mut tmp_name = dest.as_os_str().to_owned();
    tmp_name.push(".partial");
    let tmp = PathBuf::from(tmp_name);
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    std::fs::create_dir_all(&tmp)?;
    crate::jobs::report_progress("Extracting MariaDB");
    let extracted = crate::stage::extract_zip(&archive, &tmp)
        .and_then(|()| top_folder(&tmp, &release.version))
        .and_then(|top| check_required_files(&top).map(|()| top));
    let top = match extracted {
        Ok(top) => top,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
    };
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    std::fs::rename(&top, &dest)?;
    std::fs::remove_dir_all(&tmp)?;
    Ok(dest)
}

/// The zip's one top-level folder, `mariadb-<version>-winx64`. Anything else
/// at the top means the archive isn't laid out like an official build.
fn top_folder(dir: &Path, version: &str) -> Result<PathBuf> {
    let entries: Vec<_> = std::fs::read_dir(dir)?.flatten().collect();
    let expected = format!("mariadb-{version}-winx64");
    match entries.as_slice() {
        [only] if only.file_name().to_string_lossy() == expected && only.file_type()?.is_dir() => Ok(only.path()),
        _ => Err(MigrateError::GateBlocked(format!(
            "the MariaDB zip should contain one folder, {expected}; it isn't laid out like an official build"
        ))),
    }
}

fn check_required_files(dir: &Path) -> Result<()> {
    let mut missing: Vec<&str> = REQUIRED_FILES
        .iter()
        .copied()
        .filter(|f| !dir.join(f).is_file())
        .collect();
    if !dir.join("lib").join("plugin").is_dir() {
        missing.push("lib/plugin/");
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(format!(
            "the MariaDB build is missing {}; it can't replace XAMPP's MariaDB",
            missing.join(", ")
        )))
    }
}

#[cfg(test)]
#[path = "release_tests.rs"]
mod tests;
