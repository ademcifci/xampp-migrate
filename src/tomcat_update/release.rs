//! Tomcat releases from Apache: what is available, pinning one the app will
//! trust, and downloading, verifying and extracting it.
//!
//! Trust model: Apache publishes a `.sha512` next to every Tomcat zip, on the
//! same download server. Pinning requires that published SHA-512 to equal the
//! SHA-512 of the zip the app downloaded, and records it (with the file's
//! size) in `known-tomcat-releases.json` in the work folder. Every later use
//! hashes the zip again. 3.0 verifies the published SHA-512 only; PGP
//! verification is deferred (see docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §14).
//!
//! A release's zip comes from `downloads.apache.org` (the newest releases) or,
//! once it has been moved, `archive.apache.org`; a pin records both URLs.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::inventory::OFFERED_LINES;
use crate::component_version::ComponentVersion;
use crate::error::{MigrateError, Result};

pub const DOWNLOADS_BASE_URL: &str = "https://downloads.apache.org/tomcat/";
pub const ARCHIVE_BASE_URL: &str = "https://archive.apache.org/dist/tomcat/";
const KNOWN_FILENAME: &str = "known-tomcat-releases.json";
const DOWNLOADS_DIR: &str = "tomcat-downloads";
const EXTRACTED_DIR: &str = "tomcat-staged";
/// Tomcat's Windows zips are about 13 MiB.
pub const MAX_ZIP_BYTES: u64 = 40 * 1024 * 1024;
/// What a Tomcat zip may declare once unpacked (about 25 MiB in reality).
const MAX_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 20_000;

/// A pinned release: the app downloads and installs only these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TomcatRelease {
    pub version: String,
    pub zip_name: String,
    /// Tried in order: the current location, then the archive.
    pub urls: Vec<String>,
    pub sha512: String,
    pub size: u64,
    pub pinned_at: String,
}

/// One version listed in an Apache index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AvailableTomcat {
    pub version: String,
    /// `9.0`, `10.1` or `11.0`.
    pub line: String,
    pub zip_name: String,
}

/// The listing across the three indexes. A failed index doesn't hide the
/// others; its message is in `errors`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AvailableListing {
    /// Newest first.
    pub versions: Vec<AvailableTomcat>,
    pub errors: Vec<String>,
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
        crate::php_update::release::http_get_text(url)
    }
    fn download(&self, url: &str, dest: &Path, max_bytes: u64) -> Result<()> {
        crate::jobs::download_file_capped(url, dest, max_bytes)
    }
}

pub fn zip_name(version: &str) -> String {
    format!("apache-tomcat-{version}-windows-x64.zip")
}

pub fn index_url(major: u32) -> String {
    format!("{DOWNLOADS_BASE_URL}tomcat-{major}/")
}

/// Where Apache serves this version's zip and its `.sha512`, in order:
/// the current location, then the archive.
pub fn zip_urls(version: &str) -> Option<[String; 2]> {
    let major = parse_version(version)?.major;
    let name = zip_name(version);
    Some([
        format!("{DOWNLOADS_BASE_URL}tomcat-{major}/v{version}/bin/{name}"),
        format!("{ARCHIVE_BASE_URL}tomcat-{major}/v{version}/bin/{name}"),
    ])
}

/// The `.sha512` URLs, same order as [`zip_urls`].
pub fn sha512_urls(version: &str) -> Option<[String; 2]> {
    zip_urls(version).map(|[a, b]| [format!("{a}.sha512"), format!("{b}.sha512")])
}

/// `9.0.124`: three plain numbers, nothing else.
fn parse_version(text: &str) -> Option<ComponentVersion> {
    if text.contains('-') {
        return None;
    }
    ComponentVersion::parse_release(text)
}

fn line_of(v: &ComponentVersion) -> String {
    format!("{}.{}", v.major, v.minor)
}

/// The `v<major>.<minor>.<patch>/` entries of an Apache directory index, for
/// the lines this app installs only, newest first.
pub fn parse_index(html: &str, major: u32) -> Vec<AvailableTomcat> {
    let re = regex::Regex::new(r#"href="v(\d+\.\d+\.\d+)/""#).unwrap();
    let versions: BTreeSet<ComponentVersion> = re
        .captures_iter(html)
        .filter_map(|c| parse_version(&c[1]))
        .filter(|v| v.major == major && OFFERED_LINES.contains(&line_of(v).as_str()))
        .collect();
    let mut out: Vec<AvailableTomcat> = versions
        .into_iter()
        .map(|v| {
            let version = format!("{}.{}.{}", v.major, v.minor, v.patch);
            AvailableTomcat {
                line: line_of(&v),
                zip_name: zip_name(&version),
                version,
            }
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(parse_version(&a.version)));
    out
}

/// Fetches the three indexes (9, 10, 11).
pub fn fetch_available(net: &dyn Net) -> AvailableListing {
    let mut listing = AvailableListing::default();
    for major in [9, 10, 11] {
        match net.get_text(&index_url(major)) {
            Ok(html) => listing.versions.extend(parse_index(&html, major)),
            Err(e) => listing.errors.push(format!(
                "Tomcat {major}'s release list couldn't be read: {e}"
            )),
        }
    }
    listing
        .versions
        .sort_by_key(|a| std::cmp::Reverse(parse_version(&a.version)));
    listing
}

/// The SHA-512 in a `.sha512` file: `<128 hex> *<file>` (also two spaces, or
/// no asterisk, or the bare hash). When the file names a file, it must be
/// `zip_name`.
pub fn parse_sha512(text: &str, zip_name: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let (hash, rest) = match line.split_once(char::is_whitespace) {
        Some((h, r)) => (h, r.trim().trim_start_matches('*').trim()),
        None => (line, ""),
    };
    let ok_hash = hash.len() == 128 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    let ok_name = rest.is_empty() || rest == zip_name;
    (ok_hash && ok_name).then(|| hash.to_ascii_lowercase())
}

// ---- pins ------------------------------------------------------------------

pub fn known_releases_path(work: &Path) -> PathBuf {
    work.join(KNOWN_FILENAME)
}

pub fn load_pinned(work: &Path) -> Vec<TomcatRelease> {
    std::fs::read_to_string(known_releases_path(work))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The pins; empty only when there is no file. A damaged file is an error, so
/// writing a pin never replaces the others.
fn checked_pinned(work: &Path) -> Result<Vec<TomcatRelease>> {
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
            "{} is damaged ({e}); fix it or move it aside before pinning another Tomcat release. It was left as it is",
            path.display()
        ))
    })
}

pub fn save_pin(work: &Path, release: TomcatRelease) -> Result<()> {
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

/// A pinned release by version (`9.0.124`) or line (`9.0`, newest pinned).
pub fn find_pinned(work: &Path, requested: &str) -> Option<TomcatRelease> {
    let requested = requested.trim();
    let pins = load_pinned(work);
    if parse_version(requested).is_some() {
        return pins.into_iter().find(|p| p.version == requested);
    }
    pins.into_iter()
        .filter(|p| parse_version(&p.version).is_some_and(|v| line_of(&v) == requested))
        .max_by_key(|p| parse_version(&p.version))
}

#[derive(Debug, Clone, Serialize)]
pub struct TomcatPinReport {
    pub version: String,
    pub zip_name: String,
    pub archive_path: PathBuf,
    pub archive_bytes: u64,
    pub sha512: String,
    pub pinned: bool,
}

/// A version this app may pin: three numbers, in a line it installs and that
/// is still supported.
fn check_pinnable(
    work: &Path,
    version: &str,
    today: chrono::NaiveDate,
) -> Result<ComponentVersion> {
    let v = parse_version(version).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "{version:?} isn't a Tomcat version; use three numbers, like 9.0.124"
        ))
    })?;
    let line = line_of(&v);
    if !OFFERED_LINES.contains(&line.as_str()) {
        return Err(MigrateError::GateBlocked(format!(
            "Tomcat {line} isn't a line this app installs; use one of {}",
            OFFERED_LINES.join(", ")
        )));
    }
    let table = crate::extra_components::load_support(Some(work));
    if let Some(entry) = table
        .iter()
        .find(|e| e.component == "tomcat" && e.line == line)
    {
        if entry.ended || entry.end_of_life.is_some_and(|d| today > d) {
            return Err(MigrateError::GateBlocked(format!(
                "Tomcat {line} has reached end of life and gets no security fixes, so it can't be pinned"
            )));
        }
    }
    Ok(v)
}

/// Downloads `version`, checks it against the SHA-512 Apache publishes, and
/// records the pin when `approve` is set. The download is kept in
/// `tomcat-downloads`, so [`download_and_extract`] doesn't fetch it again.
pub fn pin_with(
    net: &dyn Net,
    work: &Path,
    version: &str,
    approve: bool,
    today: chrono::NaiveDate,
) -> Result<TomcatPinReport> {
    let _operation =
        crate::work_root_guard::assert_independent_work_root_access(work, "pin a Tomcat release")?;
    check_pinnable(work, version, today)?;
    let zip_name = zip_name(version);
    let hash_urls = sha512_urls(version).expect("a checked version has URLs");
    let mut published = None;
    let mut errors = Vec::new();
    for url in &hash_urls {
        crate::jobs::report_progress("Reading Apache's published SHA-512");
        match net.get_text(url) {
            Ok(text) => match parse_sha512(&text, &zip_name) {
                Some(hash) => {
                    published = Some(hash);
                    break;
                }
                None => errors.push(format!("{url}: not a SHA-512 file for {zip_name}")),
            },
            Err(MigrateError::Cancelled) => return Err(MigrateError::Cancelled),
            Err(e) => errors.push(format!("{url}: {e}")),
        }
    }
    let Some(published) = published else {
        return Err(MigrateError::GateBlocked(format!(
            "Apache's SHA-512 for Tomcat {version} couldn't be read ({}); nothing was pinned",
            errors.join("; ")
        )));
    };
    let urls = zip_urls(version)
        .expect("a checked version has URLs")
        .to_vec();
    let release = TomcatRelease {
        version: version.to_owned(),
        zip_name: zip_name.clone(),
        urls,
        sha512: published,
        size: 0,
        pinned_at: chrono::Local::now().to_rfc3339(),
    };
    let archive_path = ensure_archive(net, work, &release)?;
    let archive_bytes = std::fs::metadata(&archive_path)?.len();
    if approve {
        save_pin(
            work,
            TomcatRelease {
                size: archive_bytes,
                ..release.clone()
            },
        )?;
    }
    Ok(TomcatPinReport {
        version: release.version,
        zip_name,
        archive_path,
        archive_bytes,
        sha512: release.sha512,
        pinned: approve,
    })
}

/// [`pin_with`] over the real network.
pub fn pin_tomcat_release(work: &Path, version: &str, approve: bool) -> Result<TomcatPinReport> {
    pin_with(
        &LiveNet,
        work,
        version,
        approve,
        chrono::Local::now().date_naive(),
    )
}

// ---- download and extract --------------------------------------------------

pub fn archive_path(work: &Path, release: &TomcatRelease) -> PathBuf {
    work.join(DOWNLOADS_DIR).join(&release.zip_name)
}

/// A pin lives in a folder other programs can rewrite: it must name this
/// version's own zip, a real SHA-512, and Apache's own URLs for that file.
fn check_release_shape(release: &TomcatRelease) -> Result<()> {
    let bad = |what: &str| {
        Err(MigrateError::GateBlocked(format!(
            "the pinned entry for Tomcat {} {what}; pin the release again",
            release.version
        )))
    };
    let Some(official) = zip_urls(&release.version) else {
        return bad("has no valid version");
    };
    if release.zip_name != zip_name(&release.version) {
        return bad("names an unexpected file");
    }
    if release.sha512.len() != 128 || !release.sha512.bytes().all(|b| b.is_ascii_hexdigit()) {
        return bad("has a SHA-512 that isn't one");
    }
    if release.urls.is_empty() || release.urls.iter().any(|u| !official.contains(u)) {
        return bad("has download locations that aren't Apache's own");
    }
    Ok(())
}

fn archive_matches(path: &Path, sha512: &str) -> Result<bool> {
    let mut header = [0u8; 4];
    let n = std::fs::File::open(path)?.read(&mut header)?;
    if !crate::release::is_zip_magic(&header[..n]) {
        return Ok(false);
    }
    crate::jobs::report_progress("Verifying the Tomcat download's SHA-512");
    Ok(crate::hash::sha512_file(path)?.eq_ignore_ascii_case(sha512))
}

/// The release's zip in `tomcat-downloads\`, downloading it if missing. Its
/// SHA-512 is checked every time. A cached file that doesn't match is deleted
/// and downloaded once more; a fresh download that doesn't match is deleted
/// and refused.
pub fn ensure_archive(net: &dyn Net, work: &Path, release: &TomcatRelease) -> Result<PathBuf> {
    check_release_shape(release)?;
    let path = archive_path(work, release);
    if path.is_file() {
        if archive_matches(&path, &release.sha512)? {
            return Ok(path);
        }
        std::fs::remove_file(&path)?;
    }
    let mut errors = Vec::new();
    let mut done = false;
    for url in &release.urls {
        match net.download(url, &path, MAX_ZIP_BYTES) {
            Ok(()) => {
                done = true;
                break;
            }
            Err(MigrateError::Cancelled) => return Err(MigrateError::Cancelled),
            Err(e) => errors.push(format!("{url}: {e}")),
        }
    }
    if !done {
        return Err(MigrateError::Other(format!(
            "download failed: {}",
            errors.join("; ")
        )));
    }
    if std::fs::metadata(&path)?.len() > MAX_ZIP_BYTES || !archive_matches(&path, &release.sha512)?
    {
        let _ = std::fs::remove_file(&path);
        return Err(MigrateError::GateBlocked(format!(
            "the downloaded {} doesn't match its published SHA-512 ({}); it was deleted",
            release.zip_name, release.sha512
        )));
    }
    Ok(path)
}

pub fn extracted_dir(work: &Path, release: &TomcatRelease) -> PathBuf {
    work.join(EXTRACTED_DIR).join(&release.version)
}

/// The Tomcat folder inside [`extracted_dir`].
pub fn extracted_home(work: &Path, release: &TomcatRelease) -> PathBuf {
    extracted_dir(work, release).join(format!("apache-tomcat-{}", release.version))
}

#[derive(Debug, Clone, Serialize)]
pub struct TomcatExtract {
    pub version: String,
    /// `tomcat-staged\<version>`.
    pub dir: PathBuf,
    /// `tomcat-staged\<version>\apache-tomcat-<version>`.
    pub home: PathBuf,
    pub archive_path: PathBuf,
    pub sha512: String,
}

/// What a Tomcat release must hold for XAMPP's scripts to use it.
fn required_files(major: u32) -> Vec<String> {
    vec![
        "bin\\catalina.bat".to_owned(),
        "bin\\service.bat".to_owned(),
        format!("bin\\tomcat{major}.exe"),
        "lib\\catalina.jar".to_owned(),
        "conf\\server.xml".to_owned(),
    ]
}

/// Refuses a zip that declares more entries or data than a Tomcat release has.
fn check_zip_size(archive: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| MigrateError::Other(e.to_string()))?;
    if zip.len() > MAX_ENTRIES {
        return Err(MigrateError::GateBlocked(format!(
            "the Tomcat zip lists {} files, far more than a Tomcat release has; it wasn't extracted",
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
            "the Tomcat zip would unpack to {} MB, far more than a Tomcat release; it wasn't extracted",
            total / (1024 * 1024)
        )));
    }
    Ok(())
}

/// The extracted tree holds exactly `apache-tomcat-<version>`, with what
/// XAMPP needs, and says it is that version.
fn check_layout(dir: &Path, release: &TomcatRelease) -> Result<()> {
    let top = format!("apache-tomcat-{}", release.version);
    let mut entries: Vec<String> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    if entries != [top.clone()] || !dir.join(&top).is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "the Tomcat zip should hold exactly one folder, {top}, but holds: {}",
            if entries.is_empty() {
                "nothing".to_owned()
            } else {
                entries.join(", ")
            }
        )));
    }
    let home = dir.join(&top);
    let major = parse_version(&release.version).map_or(0, |v| v.major);
    let missing: Vec<String> = required_files(major)
        .into_iter()
        .filter(|f| !home.join(f).is_file())
        .collect();
    if !missing.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "the Tomcat release is missing {}; it can't replace XAMPP's Tomcat",
            missing.join(", ")
        )));
    }
    match crate::extra_components::tomcat_version(&home) {
        Some(v) if v == release.version => Ok(()),
        Some(v) => Err(MigrateError::GateBlocked(format!(
            "the zip is named for Tomcat {} but its RELEASE-NOTES say {v}; it wasn't used",
            release.version
        ))),
        None => Err(MigrateError::GateBlocked(
            "the Tomcat release doesn't say which version it is (RELEASE-NOTES); it wasn't used"
                .to_owned(),
        )),
    }
}

/// Downloads (if needed), verifies, and extracts a pinned release to
/// `tomcat-staged\<version>` in the work folder, replacing an earlier
/// extraction. Extracts to a `.partial` folder first, so a failed or
/// cancelled run never leaves a half-filled folder under the final name.
/// Production is not touched.
pub fn download_and_extract_with(
    net: &dyn Net,
    work: &Path,
    release: &TomcatRelease,
) -> Result<TomcatExtract> {
    let _work = crate::safety_io::operation_lock(work)?;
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
    let extracted =
        crate::stage::extract_zip(&archive, &tmp).and_then(|()| check_layout(&tmp, release));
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
    Ok(TomcatExtract {
        version: release.version.clone(),
        home: extracted_home(work, release),
        dir: dest,
        archive_path: archive,
        sha512: release.sha512.clone(),
    })
}

pub fn download_and_extract(work: &Path, release: &TomcatRelease) -> Result<TomcatExtract> {
    download_and_extract_with(&LiveNet, work, release)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha512};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io::Write;

    fn day() -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(2026, 11, 27).unwrap()
    }

    fn temp_work(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tomcat-rel-{tag}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sha512_hex(bytes: &[u8]) -> String {
        hex::encode(Sha512::digest(bytes))
    }

    /// A Tomcat zip with the given (path, content) entries.
    fn make_zip(files: &[(String, String)]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, text) in files {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(text.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn good_files(version: &str) -> Vec<(String, String)> {
        let major = version.split('.').next().unwrap();
        let top = format!("apache-tomcat-{version}");
        let mut v: Vec<(String, String)> = [
            "bin/catalina.bat".to_owned(),
            "bin/service.bat".to_owned(),
            format!("bin/tomcat{major}.exe"),
            "lib/catalina.jar".to_owned(),
            "conf/server.xml".to_owned(),
        ]
        .into_iter()
        .map(|f| (format!("{top}/{f}"), "x".to_owned()))
        .collect();
        v.push((
            format!("{top}/RELEASE-NOTES"),
            format!("Apache Tomcat Version {version}\nRelease Notes\n"),
        ));
        v
    }

    /// Serves canned responses and records every URL asked for.
    #[derive(Default)]
    struct FakeNet {
        texts: HashMap<String, std::result::Result<String, String>>,
        files: HashMap<String, Vec<u8>>,
        asked: RefCell<Vec<String>>,
    }

    impl Net for FakeNet {
        fn get_text(&self, url: &str) -> Result<String> {
            self.asked.borrow_mut().push(url.to_owned());
            match self.texts.get(url) {
                Some(Ok(t)) => Ok(t.clone()),
                Some(Err(e)) => Err(MigrateError::Other(e.clone())),
                None => Err(MigrateError::Other(format!(
                    "{url} returned HTTP 404 Not Found"
                ))),
            }
        }
        fn download(&self, url: &str, dest: &Path, max_bytes: u64) -> Result<()> {
            self.asked.borrow_mut().push(url.to_owned());
            let bytes = self
                .files
                .get(url)
                .ok_or_else(|| MigrateError::Other(format!("download HTTP 404 for {url}")))?;
            assert!(max_bytes == MAX_ZIP_BYTES, "a size cap is always passed");
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(dest, bytes).unwrap();
            Ok(())
        }
    }

    /// A net that serves `version` from the main server with the right hash.
    fn net_for(version: &str, zip: &[u8], published: &str) -> FakeNet {
        let mut net = FakeNet::default();
        let [zip_url, _] = zip_urls(version).unwrap();
        let [hash_url, _] = sha512_urls(version).unwrap();
        net.files.insert(zip_url, zip.to_vec());
        net.texts.insert(
            hash_url,
            Ok(format!("{published} *{}\n", zip_name(version))),
        );
        net
    }

    const INDEX_HTML: &str = r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>Index of /tomcat/tomcat-10</title></head><body>
<h1>Index of /tomcat/tomcat-10</h1>
<pre><img src="/icons/blank.gif" alt="Icon "> <a href="?C=N;O=D">Name</a>
<hr><img src="/icons/back.gif" alt="[PARENTDIR]"> <a href="/tomcat/">Parent Directory</a>
<img src="/icons/folder.gif" alt="[DIR]"> <a href="v10.0.27/">v10.0.27/</a>        2022-10-04 14:12    -
<img src="/icons/folder.gif" alt="[DIR]"> <a href="v10.1.61/">v10.1.61/</a>        2026-10-02 09:41    -
<img src="/icons/folder.gif" alt="[DIR]"> <a href="v10.1.62/">v10.1.62/</a>        2026-11-10 09:41    -
<img src="/icons/folder.gif" alt="[DIR]"> <a href="v10.2.0-M1/">v10.2.0-M1/</a>    2026-11-10 09:41    -
<img src="/icons/folder.gif" alt="[DIR]"> <a href="v11.0.29/">v11.0.29/</a>        2026-11-10 09:41    -
<img src="/icons/unknown.gif" alt="[   ]"> <a href="KEYS">KEYS</a>                2026-01-01 00:00    -
<hr></pre></body></html>"#;

    #[test]
    fn index_keeps_supported_lines_of_that_major_newest_first() {
        let v10: Vec<_> = parse_index(INDEX_HTML, 10)
            .into_iter()
            .map(|a| a.version)
            .collect();
        assert_eq!(
            v10,
            ["10.1.62", "10.1.61"],
            "10.0 has ended; milestones and KEYS are ignored"
        );
        // 11.0.29 is in this page but isn't major 10.
        assert!(parse_index(INDEX_HTML, 11)
            .iter()
            .any(|a| a.version == "11.0.29"));
        let all = parse_index(INDEX_HTML, 10);
        assert_eq!(all[0].line, "10.1");
        assert_eq!(all[0].zip_name, "apache-tomcat-10.1.62-windows-x64.zip");
        assert!(parse_index("<html>nothing</html>", 9).is_empty());
    }

    #[test]
    fn listing_survives_one_failed_index() {
        let mut net = FakeNet::default();
        net.texts.insert(
            index_url(9),
            Ok(r#"<a href="v9.0.124/">v9.0.124/</a><a href="v9.0.123/">v9.0.123/</a>"#.to_owned()),
        );
        net.texts.insert(index_url(10), Err("offline".into()));
        net.texts.insert(index_url(11), Ok(INDEX_HTML.to_owned()));
        let listing = fetch_available(&net);
        let versions: Vec<_> = listing
            .versions
            .iter()
            .map(|a| a.version.as_str())
            .collect();
        assert_eq!(versions, ["11.0.29", "9.0.124", "9.0.123"]);
        assert_eq!(listing.errors.len(), 1);
        assert!(listing.errors[0].contains("Tomcat 10"));
    }

    #[test]
    fn sha512_files_in_every_common_shape() {
        let h = "a".repeat(128);
        let name = "apache-tomcat-9.0.124-windows-x64.zip";
        for text in [
            format!("{h} *{name}\n"),
            format!("{h}  {name}\n"),
            format!("{h} {name}"),
            format!("{h}\n"),
            format!("\n{}  {name}\r\n", h.to_uppercase()),
        ] {
            assert_eq!(
                parse_sha512(&text, name).as_deref(),
                Some(h.as_str()),
                "{text:?}"
            );
        }
        assert_eq!(
            parse_sha512(&format!("{h} *other.zip"), name),
            None,
            "another file's hash"
        );
        assert_eq!(
            parse_sha512(&format!("{} *{name}", "a".repeat(64)), name),
            None,
            "a SHA-256"
        );
        assert_eq!(parse_sha512("<html>404</html>", name), None);
        assert_eq!(parse_sha512("", name), None);
    }

    #[test]
    fn urls_try_the_current_server_then_the_archive() {
        let [a, b] = zip_urls("10.1.62").unwrap();
        assert_eq!(
            a,
            "https://downloads.apache.org/tomcat/tomcat-10/v10.1.62/bin/apache-tomcat-10.1.62-windows-x64.zip"
        );
        assert_eq!(
            b,
            "https://archive.apache.org/dist/tomcat/tomcat-10/v10.1.62/bin/apache-tomcat-10.1.62-windows-x64.zip"
        );
        assert_eq!(sha512_urls("10.1.62").unwrap()[1], format!("{b}.sha512"));
        assert!(zip_urls("10.1").is_none() && zip_urls("10.1.62-1").is_none());
    }

    #[test]
    fn pin_records_the_matching_hash_and_a_pin_isnt_written_without_approval() {
        let work = temp_work("pin");
        let zip = make_zip(&good_files("9.0.124"));
        let net = net_for("9.0.124", &zip, &sha512_hex(&zip));
        let report = pin_with(&net, &work, "9.0.124", false, day()).unwrap();
        assert!(!report.pinned && report.archive_path.is_file());
        assert!(load_pinned(&work).is_empty());
        let report = pin_with(&net, &work, "9.0.124", true, day()).unwrap();
        assert!(report.pinned);
        assert_eq!(report.sha512, sha512_hex(&zip));
        let pins = load_pinned(&work);
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].size, zip.len() as u64);
        assert_eq!(pins[0].urls.len(), 2);
        assert_eq!(find_pinned(&work, "9.0").unwrap().version, "9.0.124");
        assert_eq!(find_pinned(&work, "9.0.124").unwrap().version, "9.0.124");
        assert!(find_pinned(&work, "10.1").is_none());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_hash_mismatch_is_refused_and_the_download_deleted() {
        let work = temp_work("mismatch");
        let zip = make_zip(&good_files("9.0.124"));
        let net = net_for("9.0.124", &zip, &"b".repeat(128));
        let err = pin_with(&net, &work, "9.0.124", true, day())
            .unwrap_err()
            .to_string();
        assert!(err.contains("doesn't match its published SHA-512"), "{err}");
        assert!(!archive_path(&work, &find_release_stub("9.0.124")).exists());
        assert!(load_pinned(&work).is_empty());
        std::fs::remove_dir_all(work).unwrap();
    }

    fn find_release_stub(version: &str) -> TomcatRelease {
        TomcatRelease {
            version: version.into(),
            zip_name: zip_name(version),
            urls: zip_urls(version).unwrap().to_vec(),
            sha512: "c".repeat(128),
            size: 0,
            pinned_at: String::new(),
        }
    }

    #[test]
    fn the_archive_server_is_used_when_the_current_one_no_longer_has_it() {
        let work = temp_work("fallback");
        let zip = make_zip(&good_files("9.0.100"));
        let mut net = FakeNet::default();
        let [_, archive_zip] = zip_urls("9.0.100").unwrap();
        let [_, archive_hash] = sha512_urls("9.0.100").unwrap();
        net.files.insert(archive_zip.clone(), zip.clone());
        net.texts.insert(
            archive_hash.clone(),
            Ok(format!("{}  {}", sha512_hex(&zip), zip_name("9.0.100"))),
        );
        pin_with(&net, &work, "9.0.100", true, day()).unwrap();
        let asked = net.asked.borrow().clone();
        let [main_hash, _] = sha512_urls("9.0.100").unwrap();
        let [main_zip, _] = zip_urls("9.0.100").unwrap();
        assert_eq!(asked, [main_hash, archive_hash, main_zip, archive_zip]);
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn unpinnable_versions_are_refused() {
        let work = temp_work("refuse");
        let net = FakeNet::default();
        for (version, expect) in [
            ("8.5.96", "isn't a line this app installs"),
            ("10.0.27", "isn't a line this app installs"),
            ("9.0", "isn't a Tomcat version"),
            ("9.0.124-1", "isn't a Tomcat version"),
            ("../x", "isn't a Tomcat version"),
        ] {
            let err = pin_with(&net, &work, version, true, day())
                .unwrap_err()
                .to_string();
            assert!(err.contains(expect), "{version}: {err}");
        }
        // 9.0 after its end date.
        let later = chrono::NaiveDate::from_ymd_opt(2027, 4, 1).unwrap();
        let err = pin_with(&net, &work, "9.0.124", true, later)
            .unwrap_err()
            .to_string();
        assert!(err.contains("end of life"), "{err}");
        assert!(
            net.asked.borrow().is_empty(),
            "nothing is asked for a refused version"
        );
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn extraction_checks_the_layout_and_the_version() {
        let work = temp_work("extract");
        let pinned = |zip: &[u8], version: &str| {
            let net = net_for(version, zip, &sha512_hex(zip));
            pin_with(&net, &work, version, true, day()).unwrap();
            (net, find_pinned(&work, version).unwrap())
        };

        // A good release extracts, and re-extracting replaces it.
        let good = make_zip(&good_files("11.0.29"));
        let (net, release) = pinned(&good, "11.0.29");
        let out = download_and_extract_with(&net, &work, &release).unwrap();
        assert!(out.home.join("bin").join("tomcat11.exe").is_file());
        assert_eq!(out.sha512, sha512_hex(&good));
        std::fs::write(out.dir.join("stale.txt"), "x").unwrap();
        download_and_extract_with(&net, &work, &release).unwrap();
        assert!(!out.dir.join("stale.txt").exists());

        // Two top folders.
        let mut two = good_files("9.0.124");
        two.push(("other-folder/readme.txt".into(), "x".into()));
        let (net, release) = pinned(&make_zip(&two), "9.0.124");
        let err = download_and_extract_with(&net, &work, &release)
            .unwrap_err()
            .to_string();
        assert!(err.contains("exactly one folder"), "{err}");
        assert!(!extracted_dir(&work, &release).exists());
        assert!(!extracted_dir(&work, &release)
            .with_extension("partial")
            .exists());

        // The wrong top folder name.
        let renamed: Vec<_> = good_files("9.0.123")
            .into_iter()
            .map(|(n, c)| (n.replace("9.0.123", "9.0.122"), c))
            .collect();
        let (net, release) = pinned(&make_zip(&renamed), "9.0.123");
        let err = download_and_extract_with(&net, &work, &release)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("exactly one folder, apache-tomcat-9.0.123"),
            "{err}"
        );

        // A required file missing.
        let missing: Vec<_> = good_files("9.0.122")
            .into_iter()
            .filter(|(n, _)| !n.ends_with("service.bat"))
            .collect();
        let (net, release) = pinned(&make_zip(&missing), "9.0.122");
        let err = download_and_extract_with(&net, &work, &release)
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing bin\\service.bat"), "{err}");

        // The release notes name another version.
        let lying: Vec<_> = good_files("9.0.121")
            .into_iter()
            .map(|(n, c)| (n, c.replace("9.0.121", "9.0.99")))
            .collect();
        let (net, release) = pinned(&make_zip(&lying), "9.0.121");
        let err = download_and_extract_with(&net, &work, &release)
            .unwrap_err()
            .to_string();
        assert!(err.contains("RELEASE-NOTES say 9.0.99"), "{err}");

        // A path that climbs out is stopped by the hardened extractor.
        let mut evil = good_files("9.0.120");
        evil.push(("apache-tomcat-9.0.120/../../escape.txt".into(), "x".into()));
        let (net, release) = pinned(&make_zip(&evil), "9.0.120");
        assert!(download_and_extract_with(&net, &work, &release).is_err());
        assert!(!work.join("escape.txt").exists());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn every_use_rehashes_and_a_tampered_cache_is_replaced() {
        let work = temp_work("tamper");
        let zip = make_zip(&good_files("9.0.124"));
        let net = net_for("9.0.124", &zip, &sha512_hex(&zip));
        pin_with(&net, &work, "9.0.124", true, day()).unwrap();
        let release = find_pinned(&work, "9.0.124").unwrap();
        let path = archive_path(&work, &release);
        std::fs::write(&path, b"PK\x03\x04tampered").unwrap();
        net.asked.borrow_mut().clear();
        ensure_archive(&net, &work, &release).unwrap();
        assert_eq!(net.asked.borrow().len(), 1, "downloaded again");
        assert_eq!(std::fs::read(&path).unwrap(), zip);
        // Untouched: no download.
        net.asked.borrow_mut().clear();
        ensure_archive(&net, &work, &release).unwrap();
        assert!(net.asked.borrow().is_empty());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_rewritten_pin_cant_redirect_the_download_or_drop_the_hash() {
        let work = temp_work("rewrite");
        let net = FakeNet::default();
        let good = find_release_stub("9.0.124");
        let cases = [
            TomcatRelease {
                urls: vec!["https://evil.example/apache-tomcat-9.0.124-windows-x64.zip".into()],
                ..good.clone()
            },
            TomcatRelease {
                urls: vec![],
                ..good.clone()
            },
            TomcatRelease {
                sha512: "abc".into(),
                ..good.clone()
            },
            TomcatRelease {
                zip_name: "../x.zip".into(),
                ..good.clone()
            },
            TomcatRelease {
                version: "9.0.124-1".into(),
                ..good.clone()
            },
        ];
        for case in cases {
            assert!(ensure_archive(&net, &work, &case).is_err(), "{case:?}");
        }
        assert!(net.asked.borrow().is_empty());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_damaged_pin_file_is_never_replaced_by_a_new_pin() {
        let work = temp_work("damaged");
        std::fs::write(known_releases_path(&work), "{ not json").unwrap();
        let err = save_pin(&work, find_release_stub("9.0.124"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("left as it is"), "{err}");
        assert_eq!(
            std::fs::read_to_string(known_releases_path(&work)).unwrap(),
            "{ not json"
        );
        std::fs::remove_dir_all(work).unwrap();
    }
}
