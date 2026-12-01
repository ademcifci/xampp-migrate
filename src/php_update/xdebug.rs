use crate::error::{MigrateError, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const PAGE: &str = "https://xdebug.org/download";
const MAX_DLL: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PhpBuild {
    pub line: String,
    pub thread_safety: String,
    pub compiler: String,
    pub architecture: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XdebugStatus {
    pub present: bool,
    pub enabled: bool,
    pub version: Option<String>,
    pub compatible: bool,
    pub reason: Option<String>,
    pub build: Option<PhpBuild>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XdebugRelease {
    pub version: String,
    pub filename: String,
    pub sha256: String,
    pub url: String,
}
#[derive(Serialize, Deserialize)]
struct Pin {
    filename: String,
    sha256: String,
    size: u64,
    source_url: String,
    date: String,
}

fn error(s: impl Into<String>) -> MigrateError {
    MigrateError::Other(s.into())
}
fn probe(php: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = crate::platform::command(php.join("php.exe"));
    cmd.current_dir(php)
        .env_remove("PHPRC")
        .env_remove("PHP_INI_SCAN_DIR")
        .args(args);
    let out = crate::platform::output_with_timeout(&mut cmd, crate::platform::SHORT_TIMEOUT)
        .map_err(|e| error(format!("PHP probe failed: {e}")))?;
    if !out.status.success() {
        return Err(error(format!(
            "PHP probe failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}
fn parse_build(text: &str) -> Result<PhpBuild> {
    let field = |key: &str| {
        text.lines().find_map(|l| {
            let (k, v) = l.split_once("=>")?;
            k.trim()
                .eq_ignore_ascii_case(key)
                .then(|| v.trim().to_string())
        })
    };
    let ver =
        field("PHP Version").ok_or_else(|| error("PHP version missing from build information"))?;
    let parts: Vec<_> = ver.split('.').collect();
    if parts.len() < 2
        || !parts[0].chars().all(|c| c.is_ascii_digit())
        || !parts[1].chars().all(|c| c.is_ascii_digit())
    {
        return Err(error("Unrecognised PHP version"));
    }
    let raw = field("PHP Extension Build").ok_or_else(|| error("PHP extension build missing"))?;
    let tokens: Vec<_> = raw.split(',').map(str::trim).collect();
    let ts = tokens
        .iter()
        .find(|s| s.eq_ignore_ascii_case("TS") || s.eq_ignore_ascii_case("NTS"))
        .ok_or_else(|| error("PHP thread safety missing"))?
        .to_ascii_lowercase();
    let compiler = tokens
        .iter()
        .find(|s| {
            s.to_ascii_lowercase()
                .strip_prefix("vs")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .ok_or_else(|| error("PHP compiler missing"))?
        .to_ascii_lowercase();
    let arch = field("Architecture").ok_or_else(|| error("PHP architecture missing"))?;
    if !arch.eq_ignore_ascii_case("x64") {
        return Err(error(format!(
            "Unsupported PHP architecture {arch}; only x64 is supported"
        )));
    }
    Ok(PhpBuild {
        line: format!("{}.{}", parts[0], parts[1]),
        thread_safety: ts,
        compiler,
        architecture: "x64".into(),
    })
}
fn build(php: &Path) -> Result<PhpBuild> {
    parse_build(&probe(php, &["-n", "-i"])?)
}

fn parse_page(page: &str, build: &PhpBuild) -> Result<XdebugRelease> {
    let section = page
        .split_once("Latest Release")
        .and_then(|(_, s)| s.split_once("Latest Pre-Release").map(|(a, _)| a))
        .ok_or_else(|| error("Xdebug download page format changed"))?;
    let latest = regex::Regex::new(r"(?i)<strong>\s*Xdebug\s+(\d+\.\d+\.\d+)\s*</strong>")
        .unwrap()
        .captures(section)
        .ok_or_else(|| error("Xdebug stable release version missing"))?[1]
        .to_string();
    let anchor = regex::Regex::new(r#"(?is)<a\s+([^>]+)>"#).unwrap();
    let attr =
        regex::Regex::new(r#"(?i)(?:^|\s)(href|title)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap();
    let name =
        regex::Regex::new(r"^php_xdebug-(\d+\.\d+\.\d+)-(\d+\.\d+)-(ts|nts)-(vs\d+)-x86_64\.dll$")
            .unwrap();
    let mut releases = Vec::new();
    let mut saw_dll = false;
    for a in anchor.captures_iter(section) {
        let mut href = None;
        let mut title = None;
        for p in attr.captures_iter(&a[1]) {
            let value = p.get(2).or_else(|| p.get(3)).unwrap().as_str();
            if p[1].eq_ignore_ascii_case("href") {
                if href.replace(value.to_string()).is_some() {
                    return Err(error("Duplicate Xdebug link attribute"));
                }
            } else {
                if title.replace(value.to_string()).is_some() {
                    return Err(error("Duplicate Xdebug link attribute"));
                }
            }
        }
        let Some(href) = href else { continue };
        if !href.contains("php_xdebug-") || !href.ends_with(".dll") {
            continue;
        }
        saw_dll = true;
        let Some(filename) = href.strip_prefix("/files/") else {
            return Err(error("Unexpected Xdebug download URL"));
        };
        let Some(c) = name.captures(filename) else {
            continue;
        };
        let title = title
            .ok_or_else(|| error("Xdebug checksum missing"))?
            .replace("&nbsp;", " ")
            .replace("&#160;", " ")
            .replace("&#xA0;", " ");
        let hash = title
            .strip_prefix("SHA256:")
            .map(str::trim)
            .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| error("Malformed Xdebug checksum"))?;
        let version = c[1].to_string();
        if releases
            .iter()
            .any(|r: &(String, String, String, String, XdebugRelease)| r.4.filename == filename)
        {
            return Err(error("Duplicate Xdebug DLL link"));
        }
        releases.push((
            version.clone(),
            c[2].to_string(),
            c[3].to_string(),
            c[4].to_string(),
            XdebugRelease {
                version,
                filename: filename.into(),
                sha256: hash.to_ascii_lowercase(),
                url: format!("https://xdebug.org{href}"),
            },
        ));
    }
    if !saw_dll || releases.is_empty() {
        return Err(error(
            "Xdebug download page has no supported stable DLL links",
        ));
    }
    releases
        .into_iter()
        .find(|r| {
            r.0 == latest
                && r.1 == build.line
                && r.2 == build.thread_safety
                && r.3 == build.compiler
        })
        .map(|r| r.4)
        .ok_or_else(|| {
            error(format!(
                "No Xdebug build for PHP {} {} {} x64",
                build.line, build.thread_safety, build.compiler
            ))
        })
}
fn read_capped(mut reader: impl std::io::Read, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        crate::jobs::check_cancelled()?;
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if bytes.len() as u64 + n as u64 > max {
            return Err(error("Xdebug download exceeds size limit"));
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    Ok(bytes)
}
fn fetch(url: &str, max: u64) -> Result<Vec<u8>> {
    // download client: proxy wanted
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| error(e.to_string()))?;
    let response = client
        .get(url)
        .send()
        .map_err(|e| error(format!("Xdebug download failed: {e}")))?;
    if !response.status().is_success() {
        return Err(error(format!(
            "Xdebug server returned HTTP {}",
            response.status()
        )));
    }
    if response.content_length().is_some_and(|n| n > max) {
        return Err(error("Xdebug download exceeds size limit"));
    }
    read_capped(response, max)
}
pub fn matching_release(php_root: &Path) -> Result<XdebugRelease> {
    let b = build(php_root)?;
    let page = String::from_utf8(fetch(PAGE, 2 * 1024 * 1024)?)
        .map_err(|_| error("Xdebug page is not UTF-8"))?;
    parse_page(&page, &b)
}
fn validate_release(r: &XdebugRelease) -> Result<()> {
    let re = regex::Regex::new(r"^php_xdebug-\d+\.\d+\.\d+-\d+\.\d+-(ts|nts)-vs\d+-x86_64\.dll$")
        .unwrap();
    if !re.is_match(&r.filename)
        || r.url != format!("https://xdebug.org/files/{}", r.filename)
        || r.sha256.len() != 64
        || !r.sha256.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(error("Invalid Xdebug release descriptor"));
    }
    Ok(())
}
pub fn download(work: &Path, release: &XdebugRelease) -> Result<PathBuf> {
    download_with(work, release, || fetch(&release.url, MAX_DLL))
}
fn download_with(
    work: &Path,
    release: &XdebugRelease,
    fetch_dll: impl FnOnce() -> Result<Vec<u8>>,
) -> Result<PathBuf> {
    validate_release(release)?;
    let pin_path = work.join("known-xdebug-releases.json");
    let mut pins: Vec<Pin> = if pin_path.exists() {
        serde_json::from_slice(&std::fs::read(&pin_path)?)?
    } else {
        Vec::new()
    };
    if let Some(old) = pins.iter().find(|p| p.filename == release.filename) {
        if !old.sha256.eq_ignore_ascii_case(&release.sha256) {
            return Err(error("Xdebug checksum differs from the existing pin"));
        }
    }
    let dir = work.join("xdebug");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(&release.filename);
    if path.exists()
        && (std::fs::metadata(&path)?.len() > MAX_DLL
            || !crate::hash::sha256_file(&path)?.eq_ignore_ascii_case(&release.sha256))
    {
        std::fs::remove_file(&path)?;
    }
    if !path.exists() {
        let bytes = fetch_dll()?;
        crate::safety_io::atomic_write(&path, &bytes)?;
    }
    let size = std::fs::metadata(&path)?.len();
    if size == 0
        || size > MAX_DLL
        || !crate::hash::sha256_file(&path)?.eq_ignore_ascii_case(&release.sha256)
    {
        std::fs::remove_file(&path)?;
        return Err(error("Xdebug download failed SHA-256 or size verification"));
    }
    if !pins.iter().any(|p| p.filename == release.filename) {
        pins.push(Pin {
            filename: release.filename.clone(),
            sha256: release.sha256.clone(),
            size,
            source_url: release.url.clone(),
            date: chrono::Utc::now().to_rfc3339(),
        });
        crate::safety_io::atomic_write(&pin_path, &serde_json::to_vec_pretty(&pins)?)?;
    }
    Ok(path)
}
pub fn prepare_matching(work: &Path, php_root: &Path) -> Result<PathBuf> {
    download(work, &matching_release(php_root)?)
}
fn select_dll(php: &Path, dlls: &[PathBuf], active: &[String]) -> Option<PathBuf> {
    if active.len() == 1 {
        let value = &active[0];
        let name = super::prepare::extension_file_name(value);
        let configured = Path::new(value);
        if configured.is_absolute() || value.contains(['/', '\\']) {
            let path = if configured.is_absolute() {
                configured.to_path_buf()
            } else {
                php.join(configured)
            };
            path.is_file().then_some(path)
        } else {
            dlls.iter()
                .find(|p| {
                    p.file_name()
                        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(&name))
                })
                .cloned()
        }
    } else if active.is_empty() && dlls.len() == 1 {
        Some(dlls[0].clone())
    } else {
        None
    }
}
pub fn status(root: &Path, _work: &Path) -> Result<XdebugStatus> {
    let php = root.join("php");
    status_for_php(&php, None)
}

pub(crate) fn status_for_php(php: &Path, future_active: Option<&Path>) -> Result<XdebugStatus> {
    let ext = php.join("ext");
    let mut dlls = Vec::new();
    if ext.is_dir() {
        for e in std::fs::read_dir(&ext)? {
            let e = e?;
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if n.starts_with("php_xdebug") && n.ends_with(".dll") && e.file_type()?.is_file() {
                dlls.push(e.path());
            }
        }
    }
    dlls.sort();
    let ini = crate::error::read_text_file(&php.join("php.ini"))?.0;
    let ini = if let Some(active) = future_active {
        let forms = super::prepare::dir_reference_forms(active);
        ini.split_inclusive('\n')
            .map(|line| {
                super::prepare::rewrite_dir_references(
                    line,
                    &forms,
                    &php.to_string_lossy().replace('\\', "/"),
                )
            })
            .collect::<String>()
    } else {
        ini
    };
    let zend_lines = ini
        .lines()
        .filter(|line| {
            line.trim()
                .split_once('=')
                .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("zend_extension"))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let active: Vec<String> = super::prepare::enabled_extensions(&zend_lines)
        .into_iter()
        .filter(|value| {
            let file = super::prepare::extension_file_name(value).to_ascii_lowercase();
            file.starts_with("php_xdebug") && file.ends_with(".dll")
        })
        .collect();
    let enabled = !active.is_empty();
    let selected = select_dll(php, &dlls, &active);
    let build_result = build(php);
    let build = build_result.as_ref().ok().cloned();
    let mut version = None;
    let mut reason = build_result.err().map(|e| e.to_string());
    if let Some(selected) = selected.filter(|_| reason.is_none()) {
        let dll = selected.to_string_lossy();
        match probe(
            php,
            &[
                "-n",
                "-d",
                "log_errors=0",
                "-d",
                &format!("zend_extension={dll}"),
                "-v",
            ],
        ) {
            Ok(out) => {
                let re = regex::Regex::new(r"(?i)with Xdebug v?(\d+\.\d+\.\d+[^,\s]*)").unwrap();
                version = re.captures(&out).map(|c| c[1].to_string());
                if version.is_none() {
                    reason = Some("Xdebug DLL did not load in isolated PHP".into());
                }
            }
            Err(e) => reason = Some(e.to_string()),
        }
    } else if reason.is_none() {
        reason = Some(
            if active.len() > 1 {
                "Multiple Xdebug directives are active"
            } else if enabled {
                "The configured Xdebug DLL was not found"
            } else if dlls.is_empty() {
                "Xdebug DLL is not present"
            } else {
                "Multiple Xdebug DLLs found; cannot determine which to test"
            }
            .into(),
        );
    }
    Ok(XdebugStatus {
        present: !dlls.is_empty(),
        enabled,
        compatible: version.is_some(),
        version,
        reason,
        build,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn b() -> PhpBuild {
        PhpBuild {
            line: "8.3".into(),
            thread_safety: "ts".into(),
            compiler: "vs16".into(),
            architecture: "x64".into(),
        }
    }
    fn page(file: &str, hash: &str) -> String {
        format!("<h2>Latest Release</h2><strong>Xdebug 3.5.3</strong><a href=\"/files/{file}\" title=\"SHA256:&nbsp;{hash}\">DLL</a><h2>Latest Pre-Release</h2>")
    }
    #[test]
    fn exact_match_and_bad_inputs() {
        let name = "php_xdebug-3.5.3-8.3-ts-vs16-x86_64.dll";
        let p = page(name, &"a".repeat(64));
        assert_eq!(parse_page(&p, &b()).unwrap().filename, name);
        assert!(parse_page(&page(name, "bad"), &b()).is_err());
        assert!(parse_page(
            &page("php_xdebug-3.5.3-8.3-vs16-nts-x86_64.dll", &"a".repeat(64)),
            &b()
        )
        .is_err());
        let mut other = b();
        other.line = "8.4".into();
        assert!(parse_page(&p, &other).is_err());
        assert!(parse_page("changed", &b()).is_err());
    }
    #[test]
    fn php_build_parser() {
        let p=parse_build("PHP Version => 8.3.12\nPHP Extension Build => API20230831,TS,VS16\nArchitecture => x64").unwrap();
        assert_eq!(p, b());
        assert!(parse_build(
            "PHP Version => 8.3.12\nPHP Extension Build => API,TS,VS16\nArchitecture => x86"
        )
        .is_err());
    }
    #[test]
    fn skips_prerelease_and_accepts_attribute_order() {
        let h = "a".repeat(64);
        let html = format!("<h2>Latest Release</h2><strong>Xdebug 3.5.3</strong><a title='SHA256:&#160;{h}' href='/files/php_xdebug-3.5.3-8.3-ts-vs16-x86_64.dll'>stable</a><h2>Latest Pre-Release</h2><a href='/files/php_xdebug-3.6.0alpha1-8.3-ts-vs16-x86_64.dll' title='SHA256:&nbsp;{h}'>preview</a>");
        assert_eq!(parse_page(&html, &b()).unwrap().version, "3.5.3");
    }
    #[test]
    fn rejects_redirected_or_unsafe_descriptor() {
        let mut r = parse_page(
            &page("php_xdebug-3.5.3-8.3-ts-vs16-x86_64.dll", &"a".repeat(64)),
            &b(),
        )
        .unwrap();
        r.url = "https://example.com/files/test.dll".into();
        assert!(validate_release(&r).is_err());
    }
    #[test]
    fn captured_page_and_no_fallback_to_older_build() {
        let fixture = include_str!("../../tests/fixtures/xdebug-download-page.html");
        let release = parse_page(fixture, &b()).unwrap();
        assert_eq!(release.version, "3.5.3");
        assert_eq!(
            release.sha256,
            "c178f05068a6f0cef4a37eaca6003a56120004bf4ac20db6ff20f6f1ce0b439e"
        );
        let altered = fixture.replace("Xdebug 3.5.3</strong>", "Xdebug 3.5.4</strong>");
        assert!(parse_page(&altered, &b()).is_err());
    }
    #[test]
    fn refuses_large_payload_and_changed_pinned_hash() {
        assert!(read_capped(std::io::repeat(1), MAX_DLL).is_err());
        let work = std::env::temp_dir().join(format!("xdebug-test-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&work).unwrap();
        let r = parse_page(
            &page("php_xdebug-3.5.3-8.3-ts-vs16-x86_64.dll", &"a".repeat(64)),
            &b(),
        )
        .unwrap();
        let pin = Pin {
            filename: r.filename.clone(),
            sha256: "b".repeat(64),
            size: 4,
            source_url: r.url.clone(),
            date: "test".into(),
        };
        std::fs::write(
            work.join("known-xdebug-releases.json"),
            serde_json::to_vec(&vec![pin]).unwrap(),
        )
        .unwrap();
        assert!(download(&work, &r)
            .unwrap_err()
            .to_string()
            .contains("existing pin"));
        let _ = std::fs::remove_dir_all(work);
    }
    #[test]
    fn selects_only_the_configured_dll() {
        let files = vec![
            PathBuf::from("ext/php_xdebug.dll"),
            PathBuf::from("ext/php_xdebug-old.dll"),
        ];
        assert_eq!(
            select_dll(Path::new("php"), &files, &["php_xdebug-old.dll".into()]),
            Some(files[1].clone())
        );
        assert_eq!(
            select_dll(Path::new("php"), &files, &["php_xdebug-missing.dll".into()]),
            None
        );
        assert_eq!(
            select_dll(
                Path::new("php"),
                &files,
                &["xdebug".into(), "php_xdebug-old.dll".into()]
            ),
            None
        );
    }
    #[test]
    fn verifies_before_pinning_and_rechecks_cached_files() {
        let work =
            std::env::temp_dir().join(format!("xdebug-cache-test-{:016x}", rand::random::<u64>()));
        let bytes = b"verified test DLL";
        let hash = crate::hash::sha256_bytes(bytes);
        let release = parse_page(
            &page("php_xdebug-3.5.3-8.3-ts-vs16-x86_64.dll", &hash),
            &b(),
        )
        .unwrap();
        assert!(download_with(&work, &release, || Ok(b"wrong".to_vec())).is_err());
        assert!(!work.join("known-xdebug-releases.json").exists());
        let path = download_with(&work, &release, || Ok(bytes.to_vec())).unwrap();
        assert!(work.join("known-xdebug-releases.json").is_file());
        std::fs::write(&path, b"tampered").unwrap();
        assert!(download_with(&work, &release, || Err(error("offline"))).is_err());
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(work);
    }
}
