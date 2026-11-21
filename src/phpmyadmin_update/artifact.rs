//! Official all-languages artifacts. URLs are derived from strict versions,
//! never taken from an editable pin. Two independent HTTPS hosts must agree.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::release::{self, Release};
use crate::component_version::ComponentVersion;
use crate::error::{MigrateError, Result};

const PINS_FILE: &str = "known-phpmyadmin-releases.json";
const DOWNLOADS_PAGE: &str = "https://www.phpmyadmin.net/downloads/";
const MAX_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub struct PinnedRelease {
    #[serde(flatten)]
    pub release: Release,
    pub zip_name: String,
    pub download_url: String,
    pub expected_sha256: String,
    pub archive_bytes: u64,
    pub pinned_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Serialize)]
pub struct PinReport {
    pub version: String,
    pub archive_path: PathBuf,
    pub archive_bytes: u64,
    pub sha256: String,
    pub pinned: bool,
}

#[derive(Serialize)]
pub struct DownloadReport {
    pub version: String,
    pub archive_path: PathBuf,
    pub extracted_dir: PathBuf,
    pub inventory_path: PathBuf,
    /// Provenance from the verified ZIP, never accepted from saved JSON or UI input.
    #[serde(skip_serializing)]
    pub(crate) baseline_cli_stubs: BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
struct BaselineRecord {
    version: String,
    expected_sha256: String,
    archive_bytes: u64,
    verified_at: chrono::DateTime<chrono::Utc>,
}

pub fn archive_name(version: &str) -> Result<String> {
    let parsed = ComponentVersion::parse_release(version)
        .filter(|v| v.build == 0 && v.to_string() == version)
        .ok_or_else(|| {
            MigrateError::GateBlocked(
                "phpMyAdmin requires an exact stable version, such as 5.2.3".into(),
            )
        })?;
    Ok(format!("phpMyAdmin-{parsed}-all-languages.zip"))
}

fn archive_url(version: &str) -> Result<String> {
    Ok(format!(
        "https://files.phpmyadmin.net/phpMyAdmin/{version}/{}",
        archive_name(version)?
    ))
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Exact checksum record, not an arbitrary 64-character substring.
pub fn checksum_from_file(text: &str, zip_name: &str) -> Result<String> {
    let mut hashes = BTreeSet::new();
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 2
            || !valid_hash(fields[0])
            || fields[1].trim_start_matches('*') != zip_name
        {
            return Err(MigrateError::GateBlocked(
                "the phpMyAdmin checksum file has an unexpected record".into(),
            ));
        }
        hashes.insert(fields[0].to_ascii_lowercase());
    }
    if hashes.len() != 1 {
        return Err(MigrateError::GateBlocked(
            "the phpMyAdmin checksum file is missing or ambiguous".into(),
        ));
    }
    Ok(hashes.into_iter().next().unwrap())
}

/// Read complete anchor attributes; repeated links are allowed only when
/// their checksums agree. A substring match must not select .asc/.sha256.
pub fn checksum_from_page(html: &str, expected_url: &str) -> Result<String> {
    let anchors = regex::Regex::new(r"(?is)<a\b[^>]*>").unwrap();
    let attributes =
        regex::Regex::new(r#"(?is)([a-z_:][a-z0-9_:.-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap();
    let mut hashes = BTreeSet::new();
    for anchor in anchors.find_iter(html) {
        let mut href = None;
        let mut hash = None;
        for attr in attributes.captures_iter(anchor.as_str()) {
            let name = attr[1].to_ascii_lowercase();
            let value = attr.get(2).or_else(|| attr.get(3)).unwrap().as_str();
            let target = match name.as_str() {
                "href" => &mut href,
                "data-sha256" => &mut hash,
                _ => continue,
            };
            if target.replace(value).is_some() {
                return Err(MigrateError::GateBlocked(
                    "duplicate phpMyAdmin download-link attributes".into(),
                ));
            }
        }
        if href != Some(expected_url) {
            continue;
        }
        let value = hash.filter(|h| valid_hash(h)).ok_or_else(|| {
            MigrateError::GateBlocked(
                "the exact phpMyAdmin download link has no valid SHA-256".into(),
            )
        })?;
        hashes.insert(value.to_ascii_lowercase());
    }
    if hashes.len() != 1 {
        return Err(MigrateError::GateBlocked(
            "the phpMyAdmin downloads page has no unambiguous checksum for this archive".into(),
        ));
    }
    Ok(hashes.into_iter().next().unwrap())
}

fn candidate(metadata: Release, checksum: &str, html: &str) -> Result<PinnedRelease> {
    release::validate_metadata(&metadata)?;
    let zip_name = archive_name(&metadata.version)?;
    let download_url = archive_url(&metadata.version)?;
    let first = checksum_from_file(checksum, &zip_name)?;
    let second = checksum_from_page(html, &download_url)?;
    if first != second {
        return Err(MigrateError::GateBlocked(
            "phpMyAdmin's two published SHA-256 values disagree; refusing to pin".into(),
        ));
    }
    Ok(PinnedRelease {
        release: metadata,
        zip_name,
        download_url,
        expected_sha256: first,
        archive_bytes: 0,
        pinned_at: chrono::Utc::now(),
    })
}

fn validate_pin(pin: &PinnedRelease) -> Result<()> {
    if pin.zip_name != archive_name(&pin.release.version)?
        || pin.download_url != archive_url(&pin.release.version)?
        || !valid_hash(&pin.expected_sha256)
        || pin.archive_bytes == 0
        || pin.archive_bytes > MAX_ARCHIVE_BYTES
    {
        return Err(MigrateError::GateBlocked(
            "invalid phpMyAdmin pin; its name, URL, checksum or size is unsafe".into(),
        ));
    }
    release::validate_metadata(&pin.release)?;
    Ok(())
}

pub fn load_pins(work: &Path) -> Result<Vec<PinnedRelease>> {
    let path = work_path(work, PINS_FILE)?;
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut pins: Vec<PinnedRelease> = serde_json::from_slice(&bytes).map_err(|_| {
        MigrateError::GateBlocked(
            "the phpMyAdmin pin registry is unreadable; restore it before pinning or downloading"
                .into(),
        )
    })?;
    let mut versions = BTreeSet::new();
    for pin in &pins {
        validate_pin(pin)?;
        if !versions.insert(&pin.release.version) {
            return Err(MigrateError::GateBlocked(
                "duplicate phpMyAdmin pins; restore the registry".into(),
            ));
        }
    }
    pins.sort_by_key(|p| std::cmp::Reverse(ComponentVersion::parse_release(&p.release.version)));
    Ok(pins)
}

fn save_pin(work: &Path, pin: PinnedRelease) -> Result<()> {
    validate_pin(&pin)?;
    let mut pins = load_pins(work)?;
    if pins.iter().any(|p| {
        p.release.version == pin.release.version
            && !p.expected_sha256.eq_ignore_ascii_case(&pin.expected_sha256)
    }) {
        return Err(MigrateError::GateBlocked("the new checksum differs from an existing trusted phpMyAdmin pin; investigate before changing trust".into()));
    }
    pins.retain(|p| p.release.version != pin.release.version);
    pins.push(pin);
    pins.sort_by_key(|p| std::cmp::Reverse(ComponentVersion::parse_release(&p.release.version)));
    crate::safety_io::atomic_write(
        &work_path(work, PINS_FILE)?,
        &serde_json::to_vec_pretty(&pins)?,
    )?;
    Ok(())
}

/// Every output must resolve beneath the chosen work root, including when
/// a pre-existing child is a junction. Reject work inside an XAMPP tree.
pub(crate) fn work_path(work: &Path, relative: &str) -> Result<PathBuf> {
    let root = crate::safety_io::normalized(work)?;
    for parent in root.ancestors() {
        if crate::discover::is_probable_xampp(parent) {
            return Err(MigrateError::GateBlocked(
                "component downloads must use a work folder outside XAMPP".into(),
            ));
        }
    }
    let path = work.join(relative);
    let actual = crate::safety_io::normalized(&path)?;
    if actual == root || !actual.starts_with(root) {
        return Err(MigrateError::GateBlocked(
            "phpMyAdmin artifact path leaves the work folder".into(),
        ));
    }
    Ok(path)
}

fn client() -> Result<reqwest::blocking::Client> {
    // download client: proxy wanted
    reqwest::blocking::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|_| MigrateError::Other("could not create the phpMyAdmin download client".into()))
}

fn fetch_text(url: &str, limit: u64) -> Result<String> {
    crate::jobs::check_cancelled()?;
    let response = client()?
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|_| {
            MigrateError::Other("could not read official phpMyAdmin checksum metadata".into())
        })?;
    if !response.status().is_success() {
        return Err(MigrateError::Other(
            "phpMyAdmin checksum metadata redirected; refusing to mix trust sources".into(),
        ));
    }
    let mut body = Vec::new();
    response.take(limit + 1).read_to_end(&mut body)?;
    if body.len() as u64 > limit {
        return Err(MigrateError::Other(
            "phpMyAdmin checksum metadata is too large".into(),
        ));
    }
    crate::jobs::check_cancelled()?;
    String::from_utf8(body)
        .map_err(|_| MigrateError::Other("phpMyAdmin checksum metadata is not UTF-8".into()))
}

pub fn pin(work: &Path, requested: &str, approve: bool) -> Result<PinReport> {
    crate::jobs::check_cancelled()?;
    archive_name(requested)?;
    work_path(work, PINS_FILE)?;
    let _guard =
        crate::work_root_guard::assert_independent_work_root_access(work, "pin phpMyAdmin")?;
    // Validate the existing registry before downloading or replacing a cache.
    let existing = load_pins(work)?;
    let metadata = release::list(true)?.releases.into_iter().find(|r| r.version == requested)
        .ok_or_else(|| MigrateError::GateBlocked("only stable releases listed in phpMyAdmin's current version feed may be pinned for updating".into()))?;
    crate::jobs::report_progress("Checking phpMyAdmin's two published SHA-256 values");
    let checksum = fetch_text(&format!("{}.sha256", archive_url(requested)?), 4096)?;
    let html = fetch_text(DOWNLOADS_PAGE, 4 * 1024 * 1024)?;
    let mut pin = candidate(metadata, &checksum, &html)?;
    if existing.iter().any(|p| {
        p.release.version == requested
            && !p.expected_sha256.eq_ignore_ascii_case(&pin.expected_sha256)
    }) {
        return Err(MigrateError::GateBlocked("the published checksum differs from the existing phpMyAdmin pin; refusing to replace the cache".into()));
    }
    let archive = ensure_archive(
        work,
        &pin.release.version,
        &pin.expected_sha256,
        pin.archive_bytes,
        false,
    )?;
    pin.archive_bytes = std::fs::metadata(&archive)?.len();
    finish_pin(work, pin, &archive, approve)
}

fn finish_pin(work: &Path, pin: PinnedRelease, archive: &Path, approve: bool) -> Result<PinReport> {
    verify_archive(archive, &pin.expected_sha256, pin.archive_bytes)?;
    crate::jobs::check_cancelled()?;
    let report = PinReport {
        version: pin.release.version.clone(),
        archive_path: archive.to_owned(),
        archive_bytes: pin.archive_bytes,
        sha256: pin.expected_sha256.clone(),
        pinned: approve,
    };
    if approve {
        save_pin(work, pin)?;
    }
    Ok(report)
}

fn verify_archive(path: &Path, expected_sha256: &str, archive_bytes: u64) -> Result<()> {
    let size = std::fs::metadata(path)?.len();
    let mut magic = [0; 4];
    let n = std::fs::File::open(path)?.read(&mut magic)?;
    if size > MAX_ARCHIVE_BYTES
        || (archive_bytes > 0 && size != archive_bytes)
        || !crate::release::is_zip_magic(&magic[..n])
        || !crate::hash::sha256_file(path)?.eq_ignore_ascii_case(expected_sha256)
    {
        return Err(MigrateError::GateBlocked(
            "phpMyAdmin archive checksum, size or ZIP header does not match; refusing to use it"
                .into(),
        ));
    }
    Ok(())
}

/// Renames the verified download into place. Antivirus often opens a file
/// the moment it is closed (and `verify_archive` has just closed it), so a
/// sharing violation is waited out as `jobs::download` does, rather than
/// failing a good download.
fn move_into_place(part: &Path, path: &Path) -> std::io::Result<()> {
    crate::component_swap::retry_io_value(crate::component_swap::FILE_LOCK_TIMEOUT, || {
        std::fs::rename(part, path)
    })
}

fn ensure_archive(
    work: &Path,
    version: &str,
    hash: &str,
    bytes: u64,
    offline: bool,
) -> Result<PathBuf> {
    let zip_name = archive_name(version)?;
    let path = work_path(work, &format!("phpmyadmin-downloads/{zip_name}"))?;
    if path.exists() {
        if verify_archive(&path, hash, bytes).is_ok() {
            return Ok(path);
        }
        std::fs::remove_file(&path)?;
        return Err(MigrateError::GateBlocked("the cached phpMyAdmin archive failed verification and was removed; retry to download a fresh copy".into()));
    }
    if offline {
        return Err(MigrateError::Other(
            "the verified phpMyAdmin archive is not cached; offline download is unavailable".into(),
        ));
    }
    let part = work_path(
        work,
        &format!(
            "phpmyadmin-downloads/{}-{:016x}.part",
            zip_name,
            rand::random::<u64>()
        ),
    )?;
    std::fs::create_dir_all(part.parent().unwrap())?;
    crate::jobs::report_progress(&format!("Downloading phpMyAdmin {version}"));
    let result = (|| -> Result<()> {
        let mut response = client()?
            .get(archive_url(version)?)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|_| MigrateError::Other("phpMyAdmin archive download failed".into()))?;
        if !response.status().is_success() {
            return Err(MigrateError::GateBlocked(
                "phpMyAdmin archive redirected; refusing an unverified download host".into(),
            ));
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_ARCHIVE_BYTES)
        {
            return Err(MigrateError::GateBlocked(
                "phpMyAdmin archive exceeds the download limit".into(),
            ));
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)?;
        let total = response.content_length();
        let mut buffer = vec![0; 256 * 1024];
        let mut size = 0u64;
        let mut last_report = std::time::Instant::now();
        loop {
            crate::jobs::check_cancelled()?;
            let n = response.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            size += n as u64;
            if size > MAX_ARCHIVE_BYTES {
                return Err(MigrateError::GateBlocked(
                    "phpMyAdmin archive exceeds the download limit".into(),
                ));
            }
            file.write_all(&buffer[..n])?;
            if last_report.elapsed() >= crate::jobs::DOWNLOAD_PROGRESS_INTERVAL {
                last_report = std::time::Instant::now();
                crate::jobs::report_progress(&crate::jobs::download_progress_message(size, total));
            }
        }
        file.sync_all()?;
        drop(file);
        verify_archive(&part, hash, bytes)?;
        crate::jobs::check_cancelled()?;
        move_into_place(&part, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result?;
    Ok(path)
}

#[cfg(test)]
#[path = "artifact_tests.rs"]
mod tests;

pub fn download(work: &Path, version: &str) -> Result<DownloadReport> {
    download_with_mode(work, version, false)
}

pub(crate) fn download_with_mode(
    work: &Path,
    version: &str,
    offline: bool,
) -> Result<DownloadReport> {
    crate::jobs::check_cancelled()?;
    archive_name(version)?;
    work_path(work, PINS_FILE)?;
    let _guard =
        crate::work_root_guard::assert_independent_work_root_access(work, "download phpMyAdmin")?;
    let pin = load_pins(work)?
        .into_iter()
        .find(|p| p.release.version == version)
        .ok_or_else(|| {
            MigrateError::GateBlocked(
                "pin this exact phpMyAdmin version with --approve before downloading".into(),
            )
        })?;
    let archive = ensure_archive(
        work,
        &pin.release.version,
        &pin.expected_sha256,
        pin.archive_bytes,
        offline,
    )?;
    extract_verified(work, &pin, &archive)
}

/// Archived releases are comparison inputs only. Their trust record and raw
/// tree are separate from upgrade pins; no PHP compatibility is invented.
pub fn baseline(work: &Path, version: &str, offline: bool) -> Result<DownloadReport> {
    crate::jobs::check_cancelled()?;
    let name = archive_name(version)?;
    let record_path = work_path(
        work,
        &format!("phpmyadmin-baselines/phpMyAdmin-{version}.verified.json"),
    )?;
    let _guard = crate::work_root_guard::assert_independent_work_root_access(
        work,
        "verify a phpMyAdmin baseline",
    )?;
    let record = match std::fs::read(&record_path) {
        Ok(bytes) => {
            let r: BaselineRecord = serde_json::from_slice(&bytes).map_err(|_| {
                MigrateError::GateBlocked(
                    "the phpMyAdmin baseline trust record is unreadable".into(),
                )
            })?;
            if r.version != version
                || !valid_hash(&r.expected_sha256)
                || r.archive_bytes == 0
                || r.archive_bytes > MAX_ARCHIVE_BYTES
            {
                return Err(MigrateError::GateBlocked(
                    "the phpMyAdmin baseline trust record is invalid".into(),
                ));
            }
            r
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if offline {
                return Err(MigrateError::Other(
                    "no verified old-release baseline is cached".into(),
                ));
            }
            let checksum = fetch_text(&format!("{}.sha256", archive_url(version)?), 4096)?;
            let html = fetch_text("https://www.phpmyadmin.net/files/", 4 * 1024 * 1024)?;
            let hash = checksum_from_file(&checksum, &name)?;
            if hash != checksum_from_page(&html, &archive_url(version)?)? {
                return Err(MigrateError::GateBlocked(
                    "the archived phpMyAdmin release's published hashes disagree".into(),
                ));
            }
            let archive = ensure_archive(work, version, &hash, 0, false)?;
            let r = BaselineRecord {
                version: version.into(),
                expected_sha256: hash,
                archive_bytes: std::fs::metadata(archive)?.len(),
                verified_at: chrono::Utc::now(),
            };
            crate::jobs::check_cancelled()?;
            crate::safety_io::atomic_write(&record_path, &serde_json::to_vec_pretty(&r)?)?;
            r
        }
        Err(e) => return Err(e.into()),
    };
    let archive = ensure_archive(
        work,
        version,
        &record.expected_sha256,
        record.archive_bytes,
        offline,
    )?;
    extract_archive(
        work,
        version,
        &record.expected_sha256,
        record.archive_bytes,
        &archive,
        "phpmyadmin-baselines",
    )
}

fn zip_entry_blocked(version: &str, name: &str, reason: &str) -> MigrateError {
    let name: String = name.chars().take(240).collect();
    MigrateError::GateBlocked(format!(
        "phpMyAdmin {version} ZIP entry {name:?} rejected: {reason}"
    ))
}

fn check_zip_layout(
    archive: &Path,
    version: &str,
    comparison_baseline: bool,
) -> Result<BTreeSet<String>> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?).map_err(|_| {
        MigrateError::GateBlocked("phpMyAdmin archive is not a readable ZIP".into())
    })?;
    let root = format!("phpMyAdmin-{version}-all-languages");
    let mut seen = BTreeSet::new();
    let mut regular_files = BTreeSet::new();
    let mut baseline_stubs = Vec::new();
    let mut size = 0u64;
    if zip.len() > 50_000 {
        return Err(MigrateError::GateBlocked(
            "phpMyAdmin ZIP has too many entries".into(),
        ));
    }
    for i in 0..zip.len() {
        crate::jobs::check_cancelled()?;
        let mut entry = zip
            .by_index(i)
            .map_err(|_| MigrateError::GateBlocked("could not read phpMyAdmin ZIP entry".into()))?;
        let name = entry
            .name()
            .map_err(|_| {
                MigrateError::GateBlocked("phpMyAdmin ZIP entry has an unreadable name".into())
            })?
            .trim_end_matches('/')
            .to_owned();
        size = size.saturating_add(entry.size());
        let unsafe_name = name.split('/').any(|part| {
            let device = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            part.is_empty()
                || part == "."
                || part == ".."
                || part.ends_with(['.', ' '])
                || part.chars().any(|c| {
                    c.is_control() || matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
                })
                || matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || (device.len() == 4
                    && (device.starts_with("COM") || device.starts_with("LPT"))
                    && device.as_bytes()[3].is_ascii_digit())
        });
        let reason = if size > 1024 * 1024 * 1024 {
            Some("uncompressed-size limit exceeded")
        } else if unsafe_name {
            Some("unsafe Windows path")
        } else if !(name == root || name.starts_with(&format!("{root}/"))) {
            Some("unexpected release directory")
        } else if !seen.insert(name.to_lowercase()) {
            Some("duplicate or case-colliding path")
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(zip_entry_blocked(version, &name, reason));
        }
        let symlink = entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000);
        if symlink {
            // Old Composer vendor/bin entries are archived link-target text.
            // Baselines are never executed. The Windows extractor writes this
            // payload as a regular file, never as a symlink or copied target.
            if !comparison_baseline
                || name.rsplit_once('/').map(|(p, _)| p)
                    != Some(format!("{root}/vendor/bin").as_str())
                || entry.size() > 4096
            {
                return Err(zip_entry_blocked(version, &name, "symlinks are forbidden except bounded Composer CLI stubs in comparison baselines"));
            }
            let mut target = String::new();
            entry
                .by_ref()
                .take(4097)
                .read_to_string(&mut target)
                .map_err(|_| zip_entry_blocked(version, &name, "unreadable baseline CLI stub"))?;
            if target.is_empty()
                || target.len() > 4096
                || target.starts_with('/')
                || target.contains(['\\', ':'])
                || target.chars().any(char::is_control)
            {
                return Err(zip_entry_blocked(
                    version,
                    &name,
                    "invalid baseline CLI stub target",
                ));
            }
            let mut resolved: Vec<&str> = name.split('/').collect();
            resolved.pop();
            for part in target.split('/') {
                match part {
                    "" | "." => {
                        return Err(zip_entry_blocked(
                            version,
                            &name,
                            "invalid baseline CLI stub target",
                        ))
                    }
                    ".." if resolved.len() > 1 => {
                        resolved.pop();
                    }
                    ".." => {
                        return Err(zip_entry_blocked(
                            version,
                            &name,
                            "baseline CLI stub escapes the release directory",
                        ))
                    }
                    _ => resolved.push(part),
                }
            }
            baseline_stubs.push((name.clone(), resolved.join("/").to_lowercase()));
        } else if !entry.is_dir() {
            regular_files.insert(name.to_lowercase());
        }
    }
    for (name, target) in &baseline_stubs {
        if !regular_files.contains(target) {
            return Err(zip_entry_blocked(
                version,
                name,
                "baseline CLI stub must name a regular file inside the same archive",
            ));
        }
    }
    if !baseline_stubs.is_empty() {
        crate::jobs::report_progress(&format!("Reading {} historical Composer CLI stubs as ordinary baseline files; no filesystem links will be created", baseline_stubs.len()));
    }
    Ok(baseline_stubs
        .into_iter()
        .map(|(name, _)| name[root.len() + 1..].to_lowercase())
        .collect())
}

fn extract_verified(work: &Path, pin: &PinnedRelease, archive: &Path) -> Result<DownloadReport> {
    extract_archive(
        work,
        &pin.release.version,
        &pin.expected_sha256,
        pin.archive_bytes,
        archive,
        "phpmyadmin-staged",
    )
}

fn extract_archive(
    work: &Path,
    version: &str,
    hash: &str,
    bytes: u64,
    archive: &Path,
    scope: &str,
) -> Result<DownloadReport> {
    verify_archive(archive, hash, bytes)?;
    let baseline_cli_stubs = check_zip_layout(archive, version, scope == "phpmyadmin-baselines")?;
    let name = format!("phpMyAdmin-{version}");
    let destination = work_path(work, &format!("{scope}/{name}"))?;
    let inventory_path = work_path(work, &format!("{scope}/{name}.files.json"))?;
    let scratch = work_path(
        work,
        &format!("{scope}/.extract-{:016x}", rand::random::<u64>()),
    )?;
    std::fs::create_dir_all(scratch.parent().unwrap())?;
    std::fs::create_dir(&scratch)?;
    let result = (|| -> Result<()> {
        crate::stage::extract_zip(archive, &scratch)?;
        let source = scratch.join(format!("{name}-all-languages"));
        for file in [
            "index.php",
            "package.json",
            "vendor/autoload.php",
            "sql/create_tables.sql",
        ] {
            if !source.join(file).is_file() {
                return Err(MigrateError::GateBlocked(
                    "phpMyAdmin ZIP is missing required release files".into(),
                ));
            }
        }
        if !source.join("libraries").is_dir() {
            return Err(MigrateError::GateBlocked(
                "phpMyAdmin ZIP is missing libraries".into(),
            ));
        }
        let package: serde_json::Value =
            serde_json::from_slice(&std::fs::read(source.join("package.json"))?)?;
        if package.get("version").and_then(|v| v.as_str()) != Some(version) {
            return Err(MigrateError::GateBlocked(
                "phpMyAdmin package.json does not match the pinned version".into(),
            ));
        }
        let inventory = crate::file_inventory::FileInventory::capture(&source)?;
        crate::jobs::check_cancelled()?;
        // Build/verify first. A failed extraction never destroys the prior raw tree.
        let old = scratch.join("previous-raw-release");
        if destination.exists() {
            std::fs::rename(&destination, &old)?;
        }
        if let Err(e) = std::fs::rename(&source, &destination) {
            if old.exists() {
                let _ = std::fs::rename(&old, &destination);
            }
            return Err(e.into());
        }
        if let Err(error) = inventory.save(&inventory_path) {
            // The inventory is part of publishing a raw release. Restore the
            // previous tree if writing it fails; atomic_write kept its old JSON.
            if std::fs::rename(&destination, &source).is_ok() && old.exists() {
                std::fs::rename(&old, &destination)?;
            }
            return Err(error.into());
        }
        Ok(())
    })();
    // These paths were resolved beneath work before creation; never touch XAMPP.
    if result.is_ok() || !scratch.join("previous-raw-release").exists() {
        let _ = std::fs::remove_dir_all(&scratch);
    }
    result?;
    Ok(DownloadReport {
        version: version.into(),
        archive_path: archive.to_owned(),
        extracted_dir: destination,
        inventory_path,
        baseline_cli_stubs,
    })
}
