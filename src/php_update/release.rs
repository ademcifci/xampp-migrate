//! PHP builds from windows.php.net: what's available, pinning one the app
//! will trust, and downloading, verifying and extracting it (P2).
//!
//! Trust model (plan §5.2, P0 findings in §0): windows.php.net publishes a
//! SHA-256 for the newest build of each release line, in both
//! `releases.json` and `sha256sum.txt`. Pinning requires those two to agree
//! and the download to match them; the hash is then recorded in
//! `known-php-releases.json` in the work folder and checked again on every
//! later use. Older builds move to `archives/`, which only publishes SHA-1,
//! so only current builds can be pinned. A pin records both the current and
//! the archive URL, so it still downloads after the build is archived.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::PhpVersion;
use crate::error::{MigrateError, Result};

pub const RELEASES_BASE_URL: &str = "https://windows.php.net/downloads/releases/";
pub const ARCHIVES_BASE_URL: &str = "https://windows.php.net/downloads/releases/archives/";
const RELEASES_JSON_URL: &str = "https://windows.php.net/downloads/releases/releases.json";
const SHA256SUM_URL: &str = "https://windows.php.net/downloads/releases/sha256sum.txt";

const KNOWN_PHP_RELEASES_FILENAME: &str = "known-php-releases.json";
const DOWNLOADS_DIR: &str = "php-downloads";
const EXTRACTED_DIR: &str = "php-staged";

/// Files XAMPP's Apache config loads from the `php` folder (P0 findings),
/// plus the CLI. A build without them can't replace XAMPP's PHP.
pub const REQUIRED_FILES: &[&str] = &[
    "php.exe",
    "php8ts.dll",
    "php8apache2_4.dll",
    "libpq.dll",
    "libsqlite3.dll",
];

/// A pinned build: the app downloads and installs only these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhpRelease {
    /// As windows.php.net names it, e.g. `8.2.35-1`.
    pub version: String,
    /// Build type key from `releases.json`, e.g. `ts-vs16-x64`.
    pub build: String,
    pub zip_name: String,
    /// Tried in order: the current location, then the archive.
    pub download_urls: Vec<String>,
    pub expected_sha256: String,
    #[serde(default)]
    pub zip_size_bytes: Option<u64>,
}

impl PhpRelease {
    pub fn php_version(&self) -> Option<PhpVersion> {
        PhpVersion::parse(&self.version)
    }
}

/// A build offered by windows.php.net right now (thread safe, x64 only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AvailablePhpBuild {
    pub line: String,
    pub version: String,
    pub build: String,
    pub zip_name: String,
    pub published_sha256: String,
    /// As published, e.g. `33.9MB`.
    pub size_label: Option<String>,
}

#[derive(Deserialize)]
struct LineEntry {
    version: String,
    #[serde(flatten)]
    builds: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct BuildEntry {
    zip: ZipEntry,
}

#[derive(Deserialize)]
struct ZipEntry {
    path: String,
    sha256: String,
    #[serde(default)]
    size: Option<String>,
}

/// Thread-safe x64 builds only: XAMPP's Apache loads PHP as a module, which
/// only the TS zips contain (`php8apache2_4.dll`), and XAMPP is 64-bit.
fn is_supported_build(key: &str) -> bool {
    key.starts_with("ts-") && key.ends_with("-x64")
}

pub fn parse_releases_json(text: &str) -> Result<Vec<AvailablePhpBuild>> {
    let lines: BTreeMap<String, LineEntry> = serde_json::from_str(text)?;
    let mut out = Vec::new();
    for (line, entry) in lines {
        for (key, value) in &entry.builds {
            if !is_supported_build(key) {
                continue;
            }
            let Ok(build) = serde_json::from_value::<BuildEntry>(value.clone()) else {
                continue;
            };
            out.push(AvailablePhpBuild {
                line: line.clone(),
                version: entry.version.clone(),
                build: key.clone(),
                zip_name: build.zip.path,
                published_sha256: build.zip.sha256.to_ascii_lowercase(),
                size_label: build.zip.size,
            });
        }
    }
    out.sort_by(|a, b| PhpVersion::parse(&b.version).cmp(&PhpVersion::parse(&a.version)));
    Ok(out)
}

/// `<sha256> *<file name>` lines, as in `sha256sum.txt`.
pub fn parse_sha256sum(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (hash, name) = line.trim().split_once(char::is_whitespace)?;
            let name = name.trim().trim_start_matches('*');
            (hash.len() == 64).then(|| (name.to_string(), hash.to_ascii_lowercase()))
        })
        .collect()
}

pub(crate) fn http_get_text(url: &str) -> Result<String> {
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

/// The current thread-safe x64 build of each line, newest first.
pub fn fetch_available_builds() -> Result<Vec<AvailablePhpBuild>> {
    parse_releases_json(&http_get_text(RELEASES_JSON_URL)?)
}

/// Picks the build `requested` names: a line (`8.2`) means its current
/// build; a version (`8.2.35`, `8.2.35-1`) must be the current build, since
/// only those have a published SHA-256.
pub fn select_build<'a>(
    available: &'a [AvailablePhpBuild],
    requested: &str,
) -> Result<&'a AvailablePhpBuild> {
    let requested = requested.trim();
    if let Some(found) = available.iter().find(|b| b.line == requested) {
        return Ok(found);
    }
    let wanted = PhpVersion::parse(requested).ok_or_else(|| {
        MigrateError::Other(format!(
            "'{requested}' is neither a release line (e.g. 8.3) nor a PHP version (e.g. 8.3.36)"
        ))
    })?;
    let on_line = available.iter().find(|b| b.line == wanted.line());
    match on_line {
        Some(b) => {
            let current = PhpVersion::parse(&b.version);
            let matches = current.is_some_and(|c| {
                if wanted.build > 0 {
                    c == wanted
                } else {
                    c.same_release(&wanted)
                }
            });
            if matches {
                Ok(b)
            } else {
                Err(MigrateError::GateBlocked(format!(
                    "PHP {requested} isn't the current {} build ({}). windows.php.net only publishes a \
                     SHA-256 for current builds, so only {} can be pinned.",
                    wanted.line(),
                    b.version,
                    b.version
                )))
            }
        }
        None => Err(MigrateError::GateBlocked(format!(
            "windows.php.net has no thread-safe x64 build for PHP {}",
            wanted.line()
        ))),
    }
}

pub fn known_php_releases_path(work_root: &Path) -> PathBuf {
    work_root.join(KNOWN_PHP_RELEASES_FILENAME)
}

pub fn load_pinned(work_root: &Path) -> Vec<PhpRelease> {
    std::fs::read_to_string(known_php_releases_path(work_root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The pins; empty only when there is no file. A file that can't be read or
/// parsed is an error, so writing a pin never replaces the operator's others
/// (the way XAMPP's own pins are protected).
fn checked_pinned(work_root: &Path) -> Result<Vec<PhpRelease>> {
    let path = known_php_releases_path(work_root);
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
    serde_json::from_str::<Vec<PhpRelease>>(&text).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "{} is damaged ({e}); fix it or move it aside before pinning another PHP build. It was left as it is",
            path.display()
        ))
    })
}

/// Adds or replaces (by version) a pin.
pub fn save_pin(work_root: &Path, release: PhpRelease) -> Result<()> {
    let mut pins = checked_pinned(work_root)?;
    pins.retain(|p| p.version != release.version);
    pins.push(release);
    pins.sort_by_key(|p| std::cmp::Reverse(p.php_version()));
    std::fs::create_dir_all(work_root)?;
    crate::safety_io::atomic_write(
        &known_php_releases_path(work_root),
        &serde_json::to_vec_pretty(&pins)?,
    )?;
    Ok(())
}

/// A pinned build by exact build (`8.2.35-1`), PHP release (`8.2.35`, its
/// highest pinned rebuild), or line (`8.2`, newest pinned).
pub fn find_pinned(work_root: &Path, requested: &str) -> Option<PhpRelease> {
    let requested = requested.trim();
    let pins = load_pinned(work_root);
    if requested.contains('-') {
        return pins.into_iter().find(|p| p.version == requested);
    }
    let wanted = PhpVersion::parse(requested);
    pins.into_iter()
        .filter(|p| match (&wanted, p.php_version()) {
            (Some(w), Some(v)) => w.same_release(&v),
            (None, Some(v)) => v.line() == requested,
            _ => false,
        })
        .max_by_key(|p| p.php_version())
}

#[derive(Debug, Clone, Serialize)]
pub struct PhpPinReport {
    pub version: String,
    pub zip_name: String,
    pub archive_path: PathBuf,
    pub archive_bytes: u64,
    pub sha256: String,
    pub pinned: bool,
}

/// Downloads the build `requested` names, checks it against both published
/// SHA-256 sources, and records the pin when `approve` is set. The download
/// is kept, so `download_and_extract` doesn't fetch it again.
/// Builds a verified `PhpRelease` for `requested` without recording a pin.
pub fn release_from_build(build: &AvailablePhpBuild) -> PhpRelease {
    PhpRelease {
        version: build.version.clone(),
        build: build.build.clone(),
        zip_name: build.zip_name.clone(),
        download_urls: official_download_urls(&build.zip_name).to_vec(),
        expected_sha256: build.published_sha256.clone(),
        zip_size_bytes: None,
    }
}

/// Resolves `requested`, checks published hashes, and returns a release
/// descriptor (no download).
pub fn fetch_verified_release(work_root: &Path, requested: &str) -> Result<PhpRelease> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work_root,
        "fetch a PHP release",
    )?;
    let available = fetch_available_builds()?;
    let build = select_build(&available, requested)?.clone();
    refuse_unsupported_line(&build, work_root, chrono::Local::now().date_naive())?;
    let sums = parse_sha256sum(&http_get_text(SHA256SUM_URL)?);
    check_published_hashes_agree(&build, &sums)?;
    Ok(release_from_build(&build))
}

pub fn pin_php_release(work_root: &Path, requested: &str, approve: bool) -> Result<PhpPinReport> {
    pin_release(work_root, requested, approve, false)
}

pub fn pin_kept_php_release(
    work_root: &Path,
    requested: &str,
    confirm_end_of_life: bool,
) -> Result<PhpPinReport> {
    pin_release(
        work_root,
        requested,
        true,
        super::kept::end_of_life_installs_requested() && confirm_end_of_life,
    )
}

fn pin_release(
    work_root: &Path,
    requested: &str,
    approve: bool,
    allow_end_of_life: bool,
) -> Result<PhpPinReport> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work_root,
        "pin a PHP release",
    )?;
    let available = fetch_available_builds()?;
    let build = select_build(&available, requested)?.clone();
    super::kept::parse_version(&build.version)?;
    if !allow_end_of_life {
        refuse_unsupported_line(&build, work_root, chrono::Local::now().date_naive())?;
    }
    let sums = parse_sha256sum(&http_get_text(SHA256SUM_URL)?);
    check_published_hashes_agree(&build, &sums)?;

    let release = release_from_build(&build);
    let archive_path = ensure_archive(work_root, &release)?;
    let archive_bytes = std::fs::metadata(&archive_path)?.len();
    if approve {
        save_pin(
            work_root,
            PhpRelease {
                zip_size_bytes: Some(archive_bytes),
                ..release.clone()
            },
        )?;
    }
    Ok(PhpPinReport {
        version: release.version,
        zip_name: release.zip_name,
        archive_path,
        archive_bytes,
        sha256: release.expected_sha256,
        pinned: approve,
    })
}

/// PHP 7 has different DLL names from the ones XAMPP 8's Apache config
/// loads, and an end-of-life line gets no security fixes, which defeats the
/// point of updating.
fn refuse_unsupported_line(
    build: &AvailablePhpBuild,
    work_root: &Path,
    today: chrono::NaiveDate,
) -> Result<()> {
    let version = PhpVersion::parse(&build.version)
        .ok_or_else(|| MigrateError::Other(format!("unreadable PHP version {}", build.version)))?;
    if version.major < 8 {
        return Err(MigrateError::GateBlocked(format!(
            "PHP {} is PHP 7; updating PHP alone only installs PHP 8",
            build.version
        )));
    }
    if let super::support::SecurityStatus::EndOfLife { line, ended } =
        super::support::assess(&version, &super::support::load_support(work_root), today)
    {
        return Err(MigrateError::GateBlocked(format!(
            "PHP {line} stopped getting security fixes on {ended}; pin a supported line instead"
        )));
    }
    Ok(())
}

/// End of life, for labelling lists; `None` when supported or unknown.
pub fn end_of_life_label(
    build: &AvailablePhpBuild,
    work_root: &Path,
    today: chrono::NaiveDate,
) -> Option<String> {
    version_end_of_life_label(&build.version, work_root, today)
}

/// As `end_of_life_label`, for a version string (`8.2.35-1`).
pub fn version_end_of_life_label(
    version: &str,
    work_root: &Path,
    today: chrono::NaiveDate,
) -> Option<String> {
    let version = PhpVersion::parse(version)?;
    match super::support::assess(&version, &super::support::load_support(work_root), today) {
        super::support::SecurityStatus::EndOfLife { ended, .. } => {
            Some(format!("end of life since {ended}"))
        }
        _ => None,
    }
}

fn check_published_hashes_agree(
    build: &AvailablePhpBuild,
    sums: &BTreeMap<String, String>,
) -> Result<()> {
    match sums.get(&build.zip_name) {
        Some(h) if *h == build.published_sha256 => Ok(()),
        Some(h) => Err(MigrateError::GateBlocked(format!(
            "windows.php.net publishes two different SHA-256 hashes for {} (releases.json {}, \
             sha256sum.txt {h}); refusing to pin",
            build.zip_name, build.published_sha256
        ))),
        None => Err(MigrateError::GateBlocked(format!(
            "sha256sum.txt on windows.php.net doesn't list {}; refusing to pin on one published hash",
            build.zip_name
        ))),
    }
}

pub fn archive_path(work_root: &Path, release: &PhpRelease) -> PathBuf {
    work_root.join(DOWNLOADS_DIR).join(&release.zip_name)
}

/// The release's zip in `php-downloads\`, downloading it if missing. Its
/// SHA-256 is checked every time. A cached file that doesn't match is
/// deleted and downloaded once more; a fresh download that doesn't match
/// is deleted and refused.
pub fn ensure_archive(work_root: &Path, release: &PhpRelease) -> Result<PathBuf> {
    if !is_safe_zip_name(&release.zip_name) {
        return Err(MigrateError::GateBlocked(format!(
            "unexpected PHP archive name: {}",
            release.zip_name
        )));
    }
    // The pin file is in the work folder, which programs running without
    // elevation can rewrite: its hash must be a real SHA-256, and downloads
    // go only to windows.php.net's own locations for this exact file.
    if release.expected_sha256.len() != 64
        || !release
            .expected_sha256
            .chars()
            .all(|c| c.is_ascii_hexdigit())
    {
        return Err(MigrateError::GateBlocked(format!(
            "the pinned SHA-256 for {} isn't a SHA-256; pin the release again",
            release.zip_name
        )));
    }
    let path = archive_path(work_root, release);
    if path.is_file() {
        if archive_matches(&path, &release.expected_sha256)? {
            return Ok(path);
        }
        std::fs::remove_file(&path)?;
    }
    let official = official_download_urls(&release.zip_name);
    if release.download_urls.is_empty()
        || release.download_urls.iter().any(|u| !official.contains(u))
    {
        return Err(MigrateError::GateBlocked(format!(
            "the pinned download locations for {} aren't windows.php.net's own; pin the release again",
            release.zip_name
        )));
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

/// Where windows.php.net serves `zip_name`: the current releases, then the
/// archive once a newer build replaces it.
fn official_download_urls(zip_name: &str) -> [String; 2] {
    [
        format!("{RELEASES_BASE_URL}{zip_name}"),
        format!("{ARCHIVES_BASE_URL}{zip_name}"),
    ]
}

/// `php-8.2.35-1-Win32-vs16-x64.zip`: a plain file name, so it can't point
/// outside the downloads folder.
fn is_safe_zip_name(name: &str) -> bool {
    name.starts_with("php-")
        && name.ends_with(".zip")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        && !name.contains("..")
}

fn archive_matches(path: &Path, expected_sha256: &str) -> Result<bool> {
    let mut header = [0u8; 4];
    let n = std::fs::File::open(path)?.read(&mut header)?;
    if !crate::release::is_zip_magic(&header[..n]) {
        return Ok(false);
    }
    crate::jobs::report_progress("Verifying the PHP download's SHA-256");
    Ok(crate::hash::sha256_file(path)?.eq_ignore_ascii_case(expected_sha256))
}

fn download_from_any(urls: &[String], dest: &Path) -> Result<()> {
    let mut errors = Vec::new();
    for url in urls {
        match crate::jobs::download_file(url, dest) {
            Ok(()) => return Ok(()),
            Err(MigrateError::Cancelled) => return Err(MigrateError::Cancelled),
            Err(e) => errors.push(format!("{url}: {e}")),
        }
    }
    Err(MigrateError::Other(format!(
        "download failed: {}",
        errors.join("; ")
    )))
}

pub fn extracted_dir(work_root: &Path, release: &PhpRelease) -> PathBuf {
    work_root
        .join(EXTRACTED_DIR)
        .join(format!("php-{}", release.version))
}

/// Downloads (if needed), verifies, and extracts a pinned release to
/// `php-staged\php-<version>` in the work folder, replacing an earlier
/// extraction of the same version. Extracts to a temporary folder first, so
/// a failed or cancelled extraction never leaves a half-filled folder under
/// the final name. Production is not touched.
pub fn download_and_extract(work_root: &Path, release: &PhpRelease) -> Result<PathBuf> {
    let _work = crate::safety_io::operation_lock(work_root)?;
    let archive = ensure_archive(work_root, release)?;
    let dest = extracted_dir(work_root, release);
    let mut tmp_name = dest.as_os_str().to_owned();
    tmp_name.push(".partial");
    let tmp = PathBuf::from(tmp_name);
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    std::fs::create_dir_all(&tmp)?;
    let extracted =
        crate::stage::extract_zip(&archive, &tmp).and_then(|()| check_required_files(&tmp));
    if let Err(e) = extracted {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    std::fs::rename(&tmp, &dest)?;
    Ok(dest)
}

fn check_required_files(dir: &Path) -> Result<()> {
    let missing: Vec<&str> = REQUIRED_FILES
        .iter()
        .copied()
        .filter(|f| !dir.join(f).is_file())
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(format!(
            "the PHP build is missing {} that XAMPP's Apache needs; it can't replace XAMPP's PHP",
            missing.join(", ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Trimmed from the real releases.json (2026-10-30).
    const RELEASES_JSON: &str = r#"{
      "8.2": {
        "version": "8.2.35-1",
        "ts-vs16-x64": {"mtime": "x", "zip": {"path": "php-8.2.35-1-Win32-vs16-x64.zip", "size": "33.9MB",
          "sha256": "811D13185E401EF6EC286B21A58DC004AB6D4E04494923D88ADD19551FAA1117"}},
        "nts-vs16-x64": {"mtime": "x", "zip": {"path": "php-8.2.35-1-nts-Win32-vs16-x64.zip", "size": "33MB",
          "sha256": "ebe75134c03869826cb1714d31fd5eb96afefa6d9fd35d786971c03020e7bce2"}},
        "ts-vs16-x86": {"mtime": "x", "zip": {"path": "php-8.2.35-1-Win32-vs16-x86.zip", "size": "30MB",
          "sha256": "aaaa"}},
        "source": {"path": "php-8.2.35-1-src.zip", "size": "1MB", "sha256": "bbbb"}
      },
      "8.4": {
        "version": "8.4.27-1",
        "ts-vs17-x64": {"mtime": "x", "zip": {"path": "php-8.4.27-1-Win32-vs17-x64.zip", "size": "35.5MB",
          "sha256": "53db2047139bdfb8e6c7c7d5860a0a6a2a4f1dcac49fcf18ae610a14d8ccdf5b"}}
      }
    }"#;

    fn temp_work(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-php-release-{tag}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn keeps_only_thread_safe_x64_builds_newest_first() {
        let builds = parse_releases_json(RELEASES_JSON).unwrap();
        let names: Vec<_> = builds.iter().map(|b| b.zip_name.as_str()).collect();
        assert_eq!(
            names,
            [
                "php-8.4.27-1-Win32-vs17-x64.zip",
                "php-8.2.35-1-Win32-vs16-x64.zip"
            ]
        );
        assert_eq!(
            builds[1].published_sha256,
            "811d13185e401ef6ec286b21a58dc004ab6d4e04494923d88add19551faa1117"
        );
        assert_eq!(builds[1].line, "8.2");
    }

    #[test]
    fn selects_by_line_or_current_version_only() {
        let builds = parse_releases_json(RELEASES_JSON).unwrap();
        assert_eq!(select_build(&builds, "8.2").unwrap().version, "8.2.35-1");
        assert_eq!(select_build(&builds, "8.2.35").unwrap().version, "8.2.35-1");
        assert_eq!(
            select_build(&builds, "8.2.35-1").unwrap().version,
            "8.2.35-1"
        );
        let err = select_build(&builds, "8.2.34").unwrap_err().to_string();
        assert!(err.contains("only 8.2.35-1 can be pinned"), "{err}");
        assert!(select_build(&builds, "8.2.35-2").is_err());
        assert!(select_build(&builds, "8.3").is_err());
        assert!(select_build(&builds, "latest").is_err());
    }

    #[test]
    fn php_7_and_end_of_life_lines_are_refused() {
        let work = temp_work("eol");
        let build = |version: &str| AvailablePhpBuild {
            line: PhpVersion::parse(version).unwrap().line(),
            version: version.into(),
            build: "ts-vs16-x64".into(),
            zip_name: format!("php-{version}-Win32-vs16-x64.zip"),
            published_sha256: "0".repeat(64),
            size_label: None,
        };
        let today = chrono::NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        assert!(refuse_unsupported_line(&build("7.4.33"), &work, today).is_err());
        let err = refuse_unsupported_line(&build("8.1.34"), &work, today)
            .unwrap_err()
            .to_string();
        assert!(err.contains("stopped getting security fixes"), "{err}");
        refuse_unsupported_line(&build("8.2.35-1"), &work, today).unwrap();
        assert!(end_of_life_label(&build("8.1.34"), &work, today).is_some());
        assert!(end_of_life_label(&build("8.4.27-1"), &work, today).is_none());
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn both_published_hashes_must_agree() {
        let builds = parse_releases_json(RELEASES_JSON).unwrap();
        let b = select_build(&builds, "8.2").unwrap();
        let sums = parse_sha256sum(
            "811d13185e401ef6ec286b21a58dc004ab6d4e04494923d88add19551faa1117 *php-8.2.35-1-Win32-vs16-x64.zip\n",
        );
        check_published_hashes_agree(b, &sums).unwrap();
        let other = parse_sha256sum(&format!(
            "{} *php-8.2.35-1-Win32-vs16-x64.zip",
            "0".repeat(64)
        ));
        assert!(check_published_hashes_agree(b, &other).is_err());
        assert!(check_published_hashes_agree(b, &BTreeMap::new()).is_err());
    }

    fn release(version: &str, sha: &str) -> PhpRelease {
        PhpRelease {
            version: version.into(),
            build: "ts-vs16-x64".into(),
            zip_name: format!("php-{version}-Win32-vs16-x64.zip"),
            // Unreachable on purpose: tests must never download.
            download_urls: vec!["http://127.0.0.1:9/never".into()],
            expected_sha256: sha.into(),
            zip_size_bytes: None,
        }
    }

    #[test]
    fn pins_are_found_by_version_release_or_line() {
        let work = temp_work("pins");
        save_pin(&work, release("8.2.35", "a")).unwrap();
        save_pin(&work, release("8.2.35-1", "b")).unwrap();
        save_pin(&work, release("8.4.27-1", "c")).unwrap();
        save_pin(&work, release("8.2.35-1", "b2")).unwrap();
        assert_eq!(load_pinned(&work).len(), 3, "re-pinning replaces");
        assert_eq!(find_pinned(&work, "8.2.35").unwrap().version, "8.2.35-1");
        assert_eq!(
            find_pinned(&work, "8.2.35-1").unwrap().expected_sha256,
            "b2"
        );
        assert_eq!(find_pinned(&work, "8.2").unwrap().version, "8.2.35-1");
        assert_eq!(find_pinned(&work, "8.4").unwrap().version, "8.4.27-1");
        assert!(find_pinned(&work, "8.3").is_none());
        let _ = std::fs::remove_dir_all(&work);
    }

    fn write_zip(path: &Path, files: &[&str]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for f in files {
            zip.start_file(*f, options).unwrap();
            zip.write_all(b"x").unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn extracts_a_verified_archive_and_replaces_an_old_extraction() {
        let work = temp_work("extract");
        let mut r = release("8.2.35-1", "");
        let archive = archive_path(&work, &r);
        let mut files = REQUIRED_FILES.to_vec();
        files.push("ext/php_curl.dll");
        write_zip(&archive, &files);
        r.expected_sha256 = crate::hash::sha256_file(&archive).unwrap();

        let stale = extracted_dir(&work, &r);
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("left-over.txt"), "old").unwrap();

        let dir = download_and_extract(&work, &r).unwrap();
        assert!(dir.join("php8apache2_4.dll").is_file());
        assert!(dir.join("ext").join("php_curl.dll").is_file());
        assert!(!dir.join("left-over.txt").exists());
        assert!(!work
            .join("php-staged")
            .join("php-8.2.35-1.partial")
            .exists());
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn refuses_an_archive_missing_what_apache_loads() {
        let work = temp_work("missing");
        let mut r = release("8.2.35-1", "");
        let archive = archive_path(&work, &r);
        write_zip(&archive, &["php.exe", "php8ts.dll"]);
        r.expected_sha256 = crate::hash::sha256_file(&archive).unwrap();
        let err = download_and_extract(&work, &r).unwrap_err().to_string();
        assert!(err.contains("php8apache2_4.dll"), "{err}");
        assert!(!extracted_dir(&work, &r).exists());
        let _ = std::fs::remove_dir_all(&work);
    }

    /// Audit 2026-11-06: the pin file's URLs and hash were used as found.
    #[test]
    fn a_rewritten_pin_cant_redirect_the_download_or_drop_the_hash() {
        let work = temp_work("rewritten-pin");
        let r = release("8.2.35-1", &"0".repeat(64));
        let err = ensure_archive(&work, &r).unwrap_err().to_string();
        assert!(err.contains("aren't windows.php.net's own"), "{err}");
        let mut no_hash = release("8.2.35-1", "");
        no_hash.download_urls = official_download_urls(&no_hash.zip_name).to_vec();
        assert!(ensure_archive(&work, &no_hash)
            .unwrap_err()
            .to_string()
            .contains("isn't a SHA-256"));
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn a_cached_archive_with_the_wrong_hash_is_not_used() {
        let work = temp_work("tampered");
        let r = release("8.2.35-1", &"0".repeat(64));
        let archive = archive_path(&work, &r);
        write_zip(&archive, REQUIRED_FILES);
        // The cached file doesn't match, so it's deleted and a fresh
        // download is tried, which can't connect in a test.
        assert!(ensure_archive(&work, &r).is_err());
        assert!(!archive.exists(), "a mismatching cached archive is deleted");
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn zip_names_are_plain_file_names() {
        assert!(is_safe_zip_name("php-8.2.35-1-Win32-vs16-x64.zip"));
        assert!(!is_safe_zip_name("../php-8.2.35.zip"));
        assert!(!is_safe_zip_name("php-8.2.35\\..\\x.zip"));
        assert!(!is_safe_zip_name("evil.zip"));
    }

    #[test]
    fn a_damaged_pin_file_is_never_replaced_by_a_new_pin() {
        let work = std::env::temp_dir().join(format!(
            "xampp-php-pins-damaged-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&work).unwrap();
        save_pin(&work, release("8.2.35-1", "a")).unwrap();
        let path = known_php_releases_path(&work);
        std::fs::write(&path, "[ { truncated").unwrap();
        let refused = save_pin(&work, release("8.3.1-1", "b"))
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("is damaged") && refused.contains("left as it is"),
            "{refused}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[ { truncated");
        let _ = std::fs::remove_dir_all(&work);
    }
}
