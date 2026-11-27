//! Production health baseline (taken while production is still live) and
//! the post-cutover comparison against it. `httpd -t` and `sc query` only
//! prove the config parses and the services run, not that the sites work.

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::{MigrateError, Result};
use crate::production_endpoints::{
    parse_apache_listen_endpoints, parse_mariadb_endpoint, Endpoint,
};

const MAX_SITE_URLS: usize = 40;
const MAX_VHOST_NAMES: usize = 30;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HTTP_BODY_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct HttpProbeTarget {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_header: Option<String>,
    /// When set, a 2xx/3xx response must contain this substring in the body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_contains: Option<String>,
}

impl HttpProbeTarget {
    fn with_url(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            host_header: None,
            body_contains: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HttpProbe {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_header: Option<String>,
    /// None when no HTTP response arrived (refused, timed out, ...).
    pub status: Option<u16>,
    #[serde(default)]
    pub error: Option<String>,
    /// Copied from the probe target at capture time for post-cutover comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_body_contains: Option<String>,
    /// Present when `required_body_contains` was set: whether the substring matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_contains_match: Option<bool>,
    /// For a redirect: where it pointed (absolute). A redirect to a login
    /// page or to HTTPS answers 3xx whatever the page behind it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_to: Option<String>,
    /// For a redirect on this machine: the status of the page it pointed
    /// to, fetched once (HTTPS certificates aren't checked: local ones are
    /// self-signed). Its bounded body is also checked for PHP errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_status: Option<u16>,
    /// For a 2xx page (including a followed local redirect destination):
    /// whether its bounded body shows a PHP fatal or parse error.
    /// XAMPP ships `display_errors = On`, and with that PHP answers 200 even
    /// when the script died, so the status alone can't tell. `None`: not a
    /// 2xx page, the body couldn't be read, or a baseline from before this
    /// was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub php_error: Option<bool>,
    /// For an HTTPS page on this computer: the SHA-256 of the certificate
    /// it was served with. Probes to this computer don't check certificates
    /// (local ones are self-signed), so a site that comes back with a
    /// different certificate, such as XAMPP's stock one after the site's own
    /// wasn't carried across, still answers 200; comparing this is how the
    /// health check notices (pass 30 L3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate_sha256: Option<String>,
}

/// What PHP prints for an error that stops the script, with `html_errors`
/// on (`<b>Fatal error</b>:`) or off (`Fatal error: ` on its own line, or
/// `PHP Fatal error:` from the CLI-style log format). Xdebug (its default
/// `develop` mode) replaces PHP's HTML display with a table headed
/// `( ! )</span> Fatal error: …`; its text mode starts the message on a new
/// line, which the plain markers already cover. Warnings and notices use the
/// same `( ! )</span>` prefix, so the marker includes the error kind.
const PHP_ERROR_MARKERS: &[&str] = &[
    "<b>Fatal error</b>:",
    "<b>Parse error</b>:",
    "\nFatal error: ",
    "\nParse error: ",
    "PHP Fatal error:",
    "PHP Parse error:",
    "( ! )</span> Fatal error:",
    "( ! )</span> Parse error:",
];

/// Whether a page's (bounded) body shows a PHP fatal or parse error.
pub(crate) fn shows_php_error(body: &str) -> bool {
    let body = body.replace("\r\n", "\n");
    let at_start = |m: &str| body.starts_with(m.trim_start_matches('\n'));
    PHP_ERROR_MARKERS
        .iter()
        .any(|m| body.contains(m) || at_start(m))
}

/// Optional entries in `cutover-wizard/health-probes.json` (in addition to legacy `urls`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthProbeSpec {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_contains: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DbProbe {
    /// The address actually probed. Older saved baselines use the endpoint note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<std::net::IpAddr>,
    pub port: u16,
    pub responding: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthSnapshot {
    pub taken_at: DateTime<Utc>,
    pub http: Vec<HttpProbe>,
    pub db: DbProbe,
    /// When true, HTTP regressions are informational only (baseline had no working URLs).
    #[serde(default)]
    pub weak_http_baseline: bool,
    /// Parsed from production `httpd.conf` (and direct includes) for debugging probes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apache_listen_endpoints: Vec<String>,
    /// MariaDB `bind-address` / `port` from `my.ini` used for the DB probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mariadb_endpoint_note: Option<String>,
}

impl HealthSnapshot {
    pub fn responding_urls(&self) -> usize {
        self.http.iter().filter(|p| probe_passes(p)).count()
    }
}

fn is_ok_status(status: Option<u16>) -> bool {
    matches!(status, Some(s) if (200..400).contains(&s))
}

fn is_redirect(status: Option<u16>) -> bool {
    matches!(status, Some(s) if (300..400).contains(&s))
}

fn is_success(status: Option<u16>) -> bool {
    matches!(status, Some(s) if (200..300).contains(&s))
}

/// Why `now` is worse than `before` for a page that passed: a page that
/// loaded must still load (a new redirect is a regression), a redirect must
/// still point to the same place, and a local page it led to that loaded
/// must still load. `None`: no regression. Baselines saved before redirects
/// were recorded compare by status class only.
fn redirect_regression(before: &HttpProbe, now: &HttpProbe) -> Option<String> {
    if is_success(before.status) && is_redirect(now.status) {
        return Some(format!(
            "now redirects (HTTP {}) to {}",
            now.status.unwrap_or_default(),
            now.redirect_to.as_deref().unwrap_or("an unknown location")
        ));
    }
    if is_redirect(before.status) {
        if !is_redirect(now.status) {
            return None; // A former redirect that now answers itself is checked by the status rules.
        }
        if let Some(target) = &before.redirect_to {
            if now.redirect_to.as_deref() != Some(target.as_str()) {
                return Some(format!(
                    "redirected to {target}, now to {}",
                    now.redirect_to.as_deref().unwrap_or("an unknown location")
                ));
            }
            if is_success(before.redirect_status) && !is_success(now.redirect_status) {
                return Some(format!(
                    "{target} loaded (HTTP {}), now {}",
                    before.redirect_status.unwrap_or_default(),
                    now.redirect_status
                        .map(|s| format!("HTTP {s}"))
                        .unwrap_or_else(|| "no answer".into())
                ));
            }
        }
    }
    None
}

/// The authority the application saw, while retaining the connection's port
/// when a generated Host override contains only a name.
fn effective_probe_url(probe: &HttpProbeTarget) -> Option<reqwest::Url> {
    let mut base = reqwest::Url::parse(&probe.url).ok()?;
    if let Some(header) = &probe.host_header {
        let authority = reqwest::Url::parse(&format!("{}://{header}/", base.scheme())).ok()?;
        base.set_host(authority.host_str()).ok()?;
        // Url normalizes an explicitly written default port away. Read it
        // from the header as well so `name:80` still overrides another port.
        if let Some(port) = header.rsplit_once(':').and_then(|(_, p)| p.parse().ok()) {
            base.set_port(Some(port)).ok()?;
        }
    }
    Some(base)
}

/// Resolve relative redirects against the application's authority, rather
/// than the physical loopback address used to reach its virtual host.
fn redirect_target(probe: &HttpProbeTarget, location: Option<&str>) -> Option<reqwest::Url> {
    let base = effective_probe_url(probe)?;
    base.join(location?.trim()).ok()
}

/// Local: the same host as the probe itself, its Host header, or loopback.
fn is_local_target(target: &reqwest::Url, probe: &HttpProbeTarget) -> bool {
    let host = target
        .host_str()
        .unwrap_or_default()
        .trim_matches(['[', ']'])
        .to_ascii_lowercase();
    let probe_host = reqwest::Url::parse(&probe.url).ok().and_then(|u| {
        u.host_str()
            .map(|h| h.trim_matches(['[', ']']).to_ascii_lowercase())
    });
    let header_host = effective_probe_url(probe).and_then(|u| {
        u.host_str()
            .map(|h| h.trim_matches(['[', ']']).to_ascii_lowercase())
    });
    matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1")
        || probe_host.as_deref() == Some(host.as_str())
        || header_host.as_deref() == Some(host.as_str())
}

/// One request to a local redirect target. A name only the Host header
/// knows is sent to the probe's own address, with that Host header.
fn follow_once(
    client: &reqwest::blocking::Client,
    target: &reqwest::Url,
    probe: &HttpProbeTarget,
) -> FollowedResponse {
    let mut url = target.clone();
    let mut host_header = None;
    if let (Some(effective), Ok(physical)) =
        (effective_probe_url(probe), reqwest::Url::parse(&probe.url))
    {
        if probe.host_header.is_some() && effective.host() == target.host() {
            host_header = target.host().map(|host| match target.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            });
            // A Host override may describe a different public port (e.g.
            // shop.test:80 reached through loopback:8088). Same-origin
            // redirects must keep using that physical connection endpoint.
            if effective.origin() == target.origin() {
                let _ = url.set_port(physical.port());
            }
            let _ = url.set_host(physical.host_str());
        }
    }
    let mut req = client.get(url);
    if let Some(host) = host_header {
        req = req.header("Host", host);
    }
    match req.send() {
        Ok(response) => {
            let status = Some(response.status().as_u16());
            if is_redirect(status) {
                return FollowedResponse {
                    status,
                    php_error: None,
                    error: Some(
                        "local redirect checking incomplete: more than one redirect".into(),
                    ),
                };
            }
            match bounded_body_text(response) {
                Ok(body) => FollowedResponse {
                    status,
                    php_error: is_success(status).then(|| shows_php_error(&body)),
                    error: None,
                },
                Err(e) => FollowedResponse {
                    status,
                    php_error: None,
                    error: Some(format!("local redirect body could not be checked: {e}")),
                },
            }
        }
        Err(e) => FollowedResponse {
            status: None,
            php_error: None,
            error: Some(format!("local redirect could not be checked: {e}")),
        },
    }
}

struct FollowedResponse {
    status: Option<u16>,
    php_error: Option<bool>,
    error: Option<String>,
}

fn probe_passes(probe: &HttpProbe) -> bool {
    if !is_ok_status(probe.status) || probe.php_error == Some(true) || probe.error.is_some() {
        return false;
    }
    match &probe.required_body_contains {
        None => true,
        Some(_) => probe.body_contains_match == Some(true),
    }
}

pub fn health_probes_path(work_root: &Path) -> PathBuf {
    work_root.join("cutover-wizard").join("health-probes.json")
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct HealthProbesFile {
    #[serde(default)]
    urls: Vec<String>,
    #[serde(default)]
    probes: Vec<HealthProbeSpec>,
}

/// Refuse an existing unreadable/invalid configuration instead of dropping
/// the sites the operator asked to check. A missing file is supported.
pub fn require_readable_probe_file(work_root: &Path) -> crate::Result<()> {
    load_health_probe_specs_checked(work_root).map(drop)
}

/// Read once: only a missing file means there are no configured checks.
fn load_health_probe_specs_checked(work_root: &Path) -> Result<Vec<HealthProbeSpec>> {
    let path = health_probes_path(work_root);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(crate::MigrateError::GateBlocked(format!(
            "{} can't be read ({e}), so the extra site URLs to check are unknown; fix or delete it",
            path.display()
        )))
        }
    };
    let file = serde_json::from_str::<HealthProbesFile>(&raw).map_err(|e| {
        crate::MigrateError::GateBlocked(format!(
            "{} isn't valid ({e}), so the extra site URLs to check are unknown; fix or delete it",
            path.display()
        ))
    })?;
    let mut out = file.probes;
    for url in file.urls {
        let u = url.trim();
        if u.is_empty() {
            continue;
        }
        if !out.iter().any(|p| p.url == u) {
            out.push(HealthProbeSpec {
                url: u.to_string(),
                host_header: None,
                body_contains: None,
            });
        }
    }
    Ok(out)
}

/// Best-effort listing for display. Operational target generation uses the
/// checked reader and propagates errors instead of discarding safeguards.
pub fn load_health_probe_specs(work_root: &Path) -> Vec<HealthProbeSpec> {
    load_health_probe_specs_checked(work_root).unwrap_or_default()
}

pub fn configured_health_probe_urls(work_root: &Path) -> Vec<String> {
    load_health_probe_specs(work_root)
        .into_iter()
        .map(|p| p.url)
        .collect()
}

pub fn load_extra_health_urls(work_root: &Path) -> Vec<String> {
    configured_health_probe_urls(work_root)
}

const ALLOW_REMOTE_HEALTH_URLS_ENV: &str = "XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS";

static ALLOW_REMOTE_HEALTH_URLS_SETTINGS: std::sync::Mutex<Option<bool>> =
    std::sync::Mutex::new(None);

pub fn set_allow_remote_health_urls_settings_override(allowed: bool) {
    if let Ok(mut guard) = ALLOW_REMOTE_HEALTH_URLS_SETTINGS.lock() {
        *guard = Some(allowed);
    }
}

pub fn allow_remote_health_urls_status() -> crate::file_inventory::OperatorBoolSettingStatus {
    let from_env = crate::file_inventory::operator_env_flag(ALLOW_REMOTE_HEALTH_URLS_ENV).is_some();
    crate::file_inventory::OperatorBoolSettingStatus {
        enabled: remote_health_urls_allowed(),
        from_env,
    }
}

fn remote_health_urls_allowed() -> bool {
    if let Some(from_env) = crate::file_inventory::operator_env_flag(ALLOW_REMOTE_HEALTH_URLS_ENV) {
        return from_env;
    }
    ALLOW_REMOTE_HEALTH_URLS_SETTINGS
        .lock()
        .ok()
        .and_then(|g| *g)
        .unwrap_or(false)
}

fn is_loopback_health_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

/// Guards persisted probe URLs: loopback-only unless the operator opts in.
pub fn validate_health_probe_url(url: &str) -> Result<()> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(MigrateError::GateBlocked(
            "health probe URL is empty".into(),
        ));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| MigrateError::GateBlocked(format!("invalid health probe URL: {e}")))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(MigrateError::GateBlocked(
            "health probe URLs must use http or https".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| MigrateError::GateBlocked("health probe URL must include a host".into()))?;
    // An IPv6 host comes back bracketed (`[::1]`); compare the address itself.
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if remote_health_urls_allowed() || is_loopback_health_host(bare) {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "health probe URL host `{host}` is not loopback; use 127.0.0.1 or localhost, enable \
         allow remote health URLs in Settings, or set XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS=1"
    )))
}

pub fn save_extra_health_urls(work_root: &Path, urls: &[String]) -> Result<()> {
    write_extra_health_urls(work_root, urls, false)
}

/// Automatic upgrade URLs augment the operator's existing advanced probes.
/// The wizard editor uses replacement semantics via `save_extra_health_urls`.
pub fn add_extra_health_urls(work_root: &Path, urls: &[String]) -> Result<()> {
    write_extra_health_urls(work_root, urls, true)
}

fn write_extra_health_urls(work_root: &Path, urls: &[String], append: bool) -> Result<()> {
    let path = health_probes_path(work_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Merging into a file that can't be read would drop its probes (and
    // their Host headers and body checks) for good.
    let existing = load_health_probe_specs_checked(work_root)?;
    let mut probes = Vec::new();
    for u in urls.iter().map(|u| u.trim()).filter(|u| !u.is_empty()) {
        validate_health_probe_url(u)?;
        if probes.iter().any(|p: &HealthProbeSpec| p.url == u) {
            continue;
        }
        // A single URL can have multiple Host or content checks. Keep all
        // of them when its URL remains in the editor.
        let retained: Vec<_> = existing.iter().filter(|p| p.url == u).cloned().collect();
        if retained.is_empty() {
            probes.push(HealthProbeSpec {
                url: u.to_string(),
                host_header: None,
                body_contains: None,
            });
        } else {
            probes.extend(retained);
        }
    }
    for spec in existing {
        if append && !probes.contains(&spec) {
            validate_health_probe_url(&spec.url)?;
            probes.push(spec);
        }
    }
    let file = HealthProbesFile {
        urls: Vec::new(),
        probes,
    };
    crate::safety_io::atomic_write(&path, serde_json::to_string_pretty(&file)?.as_bytes())?;
    Ok(())
}

/// Default vhost URLs plus name-based vhosts (`Host` header) and optional extras from `health-probes.json`.
pub fn health_targets(production_root: &Path, work_root: &Path) -> Result<Vec<HttpProbeTarget>> {
    let configured = load_health_probe_specs_checked(work_root)?;
    let listens = parse_apache_listen_endpoints(production_root);
    let primary_port = listens
        .iter()
        .find(|e| e.port == 80)
        .map(|e| e.port)
        .or_else(|| listens.first().map(|e| e.port))
        .unwrap_or(80);
    // Explicit content checks take precedence over automatically generated
    // defaults. Distinct configured requirements remain separate checks.
    let mut out: Vec<HttpProbeTarget> = Vec::new();
    for spec in &configured {
        let target = HttpProbeTarget {
            url: spec.url.clone(),
            host_header: spec.host_header.clone(),
            body_contains: spec.body_contains.clone(),
        };
        if !out.contains(&target) {
            out.push(target);
        }
    }
    let mut push = |t: HttpProbeTarget| {
        if !out
            .iter()
            .any(|p| p.url == t.url && p.host_header == t.host_header)
        {
            out.push(t);
        }
    };

    for host in ["127.0.0.1", "localhost"] {
        let base = match primary_port {
            80 => format!("http://{host}"),
            port => format!("http://{host}:{port}"),
        };
        push(HttpProbeTarget::with_url(format!("{base}/")));
        push(HttpProbeTarget::with_url(format!("{base}/dashboard/")));
    }

    let htdocs = production_root.join("htdocs");
    let mut sites: Vec<String> = std::fs::read_dir(&htdocs)
        .map(|it| {
            it.filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .filter(|e| {
                    ["index.php", "index.html", "index.htm", "wp-config.php"]
                        .iter()
                        .any(|f| e.path().join(f).is_file())
                })
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    sites.sort();
    let loopback_base = match primary_port {
        80 => "http://127.0.0.1".to_string(),
        port => format!("http://127.0.0.1:{port}"),
    };
    for name in sites.into_iter().take(MAX_SITE_URLS) {
        let path = format!("{}/", percent_encode_segment(&name));
        push(HttpProbeTarget {
            url: format!("{loopback_base}/{path}"),
            host_header: None,
            body_contains: None,
        });
        push(HttpProbeTarget {
            url: format!("{loopback_base}/{path}"),
            host_header: Some("localhost".into()),
            body_contains: None,
        });
    }

    for target in vhost_targets(production_root, primary_port)
        .into_iter()
        .take(MAX_VHOST_NAMES)
    {
        push(target);
    }

    Ok(out)
}

fn vhost_port_for_name(server_name: &str, default: u16) -> u16 {
    if let Some((_, port)) = server_name.rsplit_once(':') {
        port.parse().unwrap_or(default)
    } else {
        default
    }
}

fn host_name_only(server_name: &str) -> String {
    server_name
        .split_once(':')
        .map(|(h, _)| h.to_string())
        .unwrap_or_else(|| server_name.to_string())
}

#[cfg(test)]
fn vhost_server_names(production_root: &Path) -> Vec<String> {
    let mut names: Vec<_> = vhost_targets(production_root, 80)
        .into_iter()
        .filter_map(|target| target.host_header)
        .collect();
    names.sort();
    names.dedup();
    names.into_iter().filter(|n| n != "localhost").collect()
}

mod vhosts;
use vhosts::vhost_targets;

/// The most files followed from `httpd.conf`'s `Include`s: a loop or a
/// huge folder must not stall the health baseline.
const MAX_SCANNED_CONFIGS: usize = 200;

/// `httpd.conf`, every file it includes (`Include`/`IncludeOptional`,
/// wildcards and folders too, followed through the included files), and
/// `httpd-vhosts.conf`. Sites defined in a conf of the operator's own, such
/// as `extra/httpd-mysites.conf`, are then probed like any other.
pub(crate) fn apache_config_files_to_scan(production_root: &Path) -> Vec<PathBuf> {
    let apache = production_root.join("apache");
    let srvroot = apache.to_string_lossy().replace('\\', "/");
    let mut queue = vec![apache.join("conf").join("httpd.conf")];
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    while let Some(file) = queue.pop() {
        if out.len() >= MAX_SCANNED_CONFIGS || !seen.insert(file.clone()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        out.push(file.clone());
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((directive, args)) = line.split_once(char::is_whitespace) else {
                continue;
            };
            if !["include", "includeoptional"].contains(&directive.to_ascii_lowercase().as_str()) {
                continue;
            }
            let arg = args
                .trim()
                .trim_matches('"')
                .replace("${SRVROOT}", &srvroot)
                .replace('/', "\\");
            let target = if Path::new(&arg).is_absolute() {
                PathBuf::from(&arg)
            } else {
                apache.join(&arg)
            };
            queue.extend(expand_include(&target));
        }
    }
    let vhosts = apache.join("conf").join("extra").join("httpd-vhosts.conf");
    if !seen.contains(&vhosts) && vhosts.is_file() {
        out.push(vhosts);
    }
    out
}

/// The files an `Include` argument names: the file, the files a `*`/`?`
/// pattern matches, or every file under a folder.
fn expand_include(target: &Path) -> Vec<PathBuf> {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut found = Vec::new();
    if name.contains(['*', '?']) {
        let Some(parent) = target.parent() else {
            return found;
        };
        if let Ok(entries) = std::fs::read_dir(parent) {
            for entry in entries.flatten() {
                let path = entry.path();
                if crate::php_update::test_instance::wildcard_match(
                    &name,
                    &entry.file_name().to_string_lossy(),
                ) {
                    found.extend(expand_include(&path));
                }
            }
        }
    } else if target.is_dir() {
        for entry in walkdir::WalkDir::new(target).into_iter().flatten() {
            if entry.file_type().is_file() {
                found.push(entry.into_path());
            }
        }
    } else if target.is_file() {
        found.push(target.to_path_buf());
    }
    found
}

fn parse_server_names(text: &str) -> Vec<String> {
    let re = Regex::new(r"(?im)^[ \t]*Server(?:Name|Alias)[ \t]+(\S+)").unwrap();
    re.captures_iter(text).map(|c| c[1].to_string()).collect()
}

fn percent_encode_segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn probe_http(targets: &[HttpProbeTarget]) -> Vec<HttpProbe> {
    let client = crate::local_http::client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .build();
    // Only for following a redirect on this machine (local HTTPS is
    // self-signed); never for the probe itself.
    let follower = crate::local_http::client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .danger_accept_invalid_certs(true)
        .build()
        .ok();
    let client = match client {
        Ok(c) => c,
        Err(e) => {
            return targets
                .iter()
                .map(|t| HttpProbe {
                    url: t.url.clone(),
                    host_header: t.host_header.clone(),
                    status: None,
                    error: Some(e.to_string()),
                    required_body_contains: t.body_contains.clone(),
                    body_contains_match: None,
                    redirect_to: None,
                    redirect_status: None,
                    php_error: None,
                    certificate_sha256: None,
                })
                .collect()
        }
    };
    targets
        .iter()
        .map(|t| {
            // An HTTPS page on this computer is served with XAMPP's own
            // certificate or the local authority's, which this client's
            // built-in roots don't know. The request never leaves the
            // machine, so it is made without certificate checks, and with the
            // site's name as SNI so Apache picks the right virtual host.
            let loopback = loopback_tls_plan(&t.url, t.host_header.as_deref()).and_then(|plan| {
                let mut builder = crate::local_http::client_builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(HTTP_TIMEOUT)
                    .danger_accept_invalid_certs(true)
                    .tls_info(true);
                if let Some((name, addr)) = plan.resolve {
                    builder = builder.resolve(&name, addr);
                }
                builder.build().ok().map(|c| (c, plan.url))
            });
            let (own, url);
            let (client, url): (&reqwest::blocking::Client, &str) = match loopback {
                Some((c, u)) => {
                    own = c;
                    url = u;
                    (&own, url.as_str())
                }
                None => (&client, t.url.as_str()),
            };
            let mut req = client.get(url);
            if let Some(host) = &t.host_header {
                req = req.header("Host", host);
            }
            match req.send() {
                Ok(resp) => {
                    let status = Some(resp.status().as_u16());
                    let certificate_sha256 = resp
                        .extensions()
                        .get::<reqwest::tls::TlsInfo>()
                        .and_then(|info| info.peer_certificate())
                        .map(crate::hash::sha256_bytes);
                    let target = is_redirect(status)
                        .then(|| {
                            redirect_target(
                                t,
                                resp.headers()
                                    .get(reqwest::header::LOCATION)
                                    .and_then(|v| v.to_str().ok()),
                            )
                        })
                        .flatten();
                    // One bounded read serves both the operator's substring
                    // and the PHP error check (2xx pages only).
                    let (body, body_error) = if t.body_contains.is_some() || is_success(status) {
                        match bounded_body_text(resp) {
                            Ok(body) => (Some(body), None),
                            Err(e) => (
                                None,
                                Some(format!("response body could not be checked: {e}")),
                            ),
                        }
                    } else {
                        (None, None)
                    };
                    let body_match = t
                        .body_contains
                        .as_ref()
                        .map(|needle| body.as_deref().is_some_and(|b| b.contains(needle.as_str())));
                    let php_error = is_success(status)
                        .then(|| body.as_deref().map(shows_php_error))
                        .flatten();
                    let followed = match (&target, &follower) {
                        (Some(target), Some(follower)) if is_local_target(target, t) => {
                            Some(follow_once(follower, target, t))
                        }
                        (Some(target), None) if is_local_target(target, t) => {
                            Some(FollowedResponse {
                                status: None,
                                php_error: None,
                                error: Some("local redirect client could not be built".into()),
                            })
                        }
                        _ => None,
                    };
                    HttpProbe {
                        url: t.url.clone(),
                        host_header: t.host_header.clone(),
                        status,
                        error: body_error
                            .or_else(|| followed.as_ref().and_then(|r| r.error.clone())),
                        required_body_contains: t.body_contains.clone(),
                        body_contains_match: body_match,
                        redirect_to: target.map(|u| u.to_string()),
                        redirect_status: followed.as_ref().and_then(|r| r.status),
                        php_error: followed.as_ref().map_or(php_error, |r| r.php_error),
                        certificate_sha256,
                    }
                }
                Err(e) => HttpProbe {
                    url: t.url.clone(),
                    host_header: t.host_header.clone(),
                    status: None,
                    error: Some(e.to_string()),
                    required_body_contains: t.body_contains.clone(),
                    body_contains_match: None,
                    redirect_to: None,
                    redirect_status: None,
                    php_error: None,
                    certificate_sha256: None,
                },
            }
        })
        .collect()
}

/// How to reach an `https://` page on this computer.
struct LoopbackTlsPlan {
    /// The URL to request: the site's name in place of the loopback address,
    /// so the TLS handshake carries it as SNI.
    url: String,
    /// The name to point at the loopback address and where.
    resolve: Option<(String, std::net::SocketAddr)>,
}

/// `Some` for an HTTPS URL whose host is this computer (a loopback address or
/// `localhost`); `None` for anything else, which is checked normally.
fn loopback_tls_plan(url: &str, host_header: Option<&str>) -> Option<LoopbackTlsPlan> {
    let mut parsed = reqwest::Url::parse(url).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_matches(['[', ']'])
        .to_ascii_lowercase();
    if host == "localhost" {
        return Some(LoopbackTlsPlan {
            url: url.to_string(),
            resolve: None,
        });
    }
    let ip: std::net::IpAddr = host.parse().ok()?;
    if !ip.is_loopback() {
        return None;
    }
    let port = parsed.port_or_known_default()?;
    let name = host_header
        .map(|h| {
            h.trim().rsplit_once(':').map_or(h.trim(), |(n, p)| {
                if p.chars().all(|c| c.is_ascii_digit()) {
                    n
                } else {
                    h.trim()
                }
            })
        })
        .filter(|n| !n.is_empty() && n.parse::<std::net::IpAddr>().is_err())
        .filter(|n| {
            n.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        });
    match name {
        Some(name) if parsed.set_host(Some(name)).is_ok() => Some(LoopbackTlsPlan {
            url: parsed.to_string(),
            resolve: Some((name.to_string(), std::net::SocketAddr::new(ip, port))),
        }),
        _ => Some(LoopbackTlsPlan {
            url: url.to_string(),
            resolve: None,
        }),
    }
}

/// Search only the bounded prefix. The reader never buffers the remainder,
/// including for responses without Content-Length (chunked transfer).
fn bounded_body_text(reader: impl Read) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_HTTP_BODY_BYTES as u64)
        .read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
fn bounded_body_contains(reader: impl Read, needle: &str) -> std::io::Result<bool> {
    Ok(bounded_body_text(reader)?.contains(needle))
}

#[cfg(test)]
mod bounded_tests {
    use super::*;

    fn probe(status: u16, redirect_to: Option<&str>, redirect_status: Option<u16>) -> HttpProbe {
        HttpProbe {
            url: "http://127.0.0.1/shop/".into(),
            host_header: None,
            status: Some(status),
            error: None,
            required_body_contains: None,
            body_contains_match: None,
            redirect_to: redirect_to.map(str::to_owned),
            redirect_status,
            php_error: None,
            certificate_sha256: None,
        }
    }

    #[test]
    fn a_changed_https_certificate_is_a_warning_not_a_regression() {
        let with_cert = |cert: Option<&str>| HttpProbe {
            certificate_sha256: cert.map(str::to_owned),
            ..probe(200, None, None)
        };
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let before = [with_cert(Some(&a))];
        let changed = [with_cert(Some(&b))];
        assert!(regressions_http_probes(&before, &changed).is_empty());
        let warnings = certificate_changes(&before, &changed);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("different HTTPS certificate"),
            "{warnings:?}"
        );
        assert!(certificate_changes(&before, &[with_cert(Some(&a.to_uppercase()))]).is_empty());
        // A baseline from before fingerprints, or a plain HTTP page, has
        // nothing to compare.
        assert!(certificate_changes(&[with_cert(None)], &changed).is_empty());
        assert!(certificate_changes(&before, &[with_cert(None)]).is_empty());
    }

    #[test]
    fn a_redirect_only_passes_when_it_still_goes_to_a_page_that_loads() {
        let ok = |before: HttpProbe, now: HttpProbe| regressions_http_probes(&[before], &[now]);
        // A page that loaded and now redirects (to a setup or login page) is a regression.
        let r = ok(
            probe(200, None, None),
            probe(
                302,
                Some("http://127.0.0.1/shop/wp-admin/install.php"),
                Some(200),
            ),
        );
        assert!(
            r.len() == 1 && r[0].contains("now redirects") && r[0].contains("install.php"),
            "{r:?}"
        );
        // The same redirect to a page that still loads is fine.
        assert!(ok(
            probe(301, Some("https://127.0.0.1/shop/"), Some(200)),
            probe(301, Some("https://127.0.0.1/shop/"), Some(200))
        )
        .is_empty());
        // HTTP -> HTTPS still redirects, but the HTTPS page broke.
        let r = ok(
            probe(301, Some("https://127.0.0.1/shop/"), Some(200)),
            probe(301, Some("https://127.0.0.1/shop/"), Some(500)),
        );
        assert!(r.len() == 1 && r[0].contains("HTTP 500"), "{r:?}");
        // Somewhere else now.
        let r = ok(
            probe(302, Some("http://127.0.0.1/login"), None),
            probe(302, Some("http://127.0.0.1/error"), None),
        );
        assert!(
            r.len() == 1 && r[0].contains("now to http://127.0.0.1/error"),
            "{r:?}"
        );
        // An older baseline without the target compares by status class only.
        assert!(ok(
            probe(302, None, None),
            probe(302, Some("http://127.0.0.1/x"), None)
        )
        .is_empty());
    }

    #[test]
    fn https_pages_on_this_computer_are_requested_by_name_so_sni_is_sent() {
        let plan = loopback_tls_plan("https://127.0.0.1:8443/shop/", Some("shop.test")).unwrap();
        assert_eq!(plan.url, "https://shop.test:8443/shop/");
        let (name, addr) = plan.resolve.unwrap();
        assert_eq!(name, "shop.test");
        assert_eq!(addr, "127.0.0.1:8443".parse().unwrap());
        // A Host header that carries a port still gives a bare name for SNI.
        let plan = loopback_tls_plan("https://127.0.0.1/", Some("shop.test:443")).unwrap();
        assert_eq!(plan.resolve.unwrap().0, "shop.test");
        // No name to send, or localhost: still tolerated, nothing to resolve.
        assert!(loopback_tls_plan("https://127.0.0.1/", None)
            .unwrap()
            .resolve
            .is_none());
        assert!(loopback_tls_plan("https://localhost:8443/x", None)
            .unwrap()
            .resolve
            .is_none());
        // HTTP, and HTTPS to another computer, keep the normal checks.
        assert!(loopback_tls_plan("http://127.0.0.1/", Some("a.test")).is_none());
        assert!(loopback_tls_plan("https://example.com/", None).is_none());
        assert!(loopback_tls_plan("https://192.168.1.5/", Some("a.test")).is_none());
    }

    #[test]
    fn only_pages_that_loaded_count_as_compared() {
        let mut failed = probe(500, None, None);
        failed.url = "http://127.0.0.1/b/".into();
        assert_eq!(passing_probe_count(&[probe(200, None, None), failed]), 1);
        assert_eq!(passing_probe_count(&[]), 0);
    }

    #[test]
    fn php_error_text_is_recognised_with_html_errors_on_or_off() {
        assert!(shows_php_error(
            "<br />\n<b>Fatal error</b>:  Uncaught Error: Call to undefined function create_function() in C:\\xampp\\htdocs\\a\\index.php:3"
        ));
        assert!(shows_php_error(
            "<b>Parse error</b>:  syntax error, unexpected token"
        ));
        assert!(shows_php_error("Fatal error: Uncaught TypeError: count()"));
        assert!(shows_php_error(
            "<p>Hi</p>\r\nFatal error: Allowed memory size"
        ));
        assert!(shows_php_error("PHP Parse error:  syntax error"));
        // Warnings and notices don't stop the page; prose isn't an error.
        assert!(!shows_php_error(
            "<br />\n<b>Warning</b>:  Undefined variable $x"
        ));
        assert!(!shows_php_error(
            "<b>Deprecated</b>:  Creation of dynamic property"
        ));
        assert!(!shows_php_error("<p>How to fix a fatal error in PHP</p>"));
    }

    /// Xdebug 3's HTML error table (`develop` mode, `html_errors` on), laid
    /// out as Xdebug's `html_formats` print it.
    const XDEBUG_FATAL: &str = "<br />\n<font size='1'><table class='xdebug-error xe-uncaught-error' dir='ltr' border='1' cellspacing='0' cellpadding='1'>\n<tr><th align='left' bgcolor='#f57900' colspan=\"5\"><span style='background-color: #cc0000; color: #fce94f; font-size: x-large;'>( ! )</span> Fatal error: Uncaught Error: Call to undefined function create_function() in C:\\xampp\\htdocs\\a\\index.php on line <i>3</i></th></tr>\n";

    #[test]
    fn xdebug_error_tables_are_recognised_but_its_warnings_are_not() {
        assert!(shows_php_error(XDEBUG_FATAL));
        assert!(shows_php_error(&XDEBUG_FATAL.replace(
            "Fatal error: Uncaught Error: Call to undefined function create_function()",
            "Parse error: syntax error, unexpected token \"}\""
        )));
        // Xdebug's text mode starts the message on its own line.
        assert!(shows_php_error(
            "<p>Hi</p>\nFatal error: Uncaught Error: Call to undefined function each() in C:\\xampp\\htdocs\\a\\index.php on line 3\n"
        ));
        assert!(!shows_php_error(&XDEBUG_FATAL.replace(
            "Fatal error: Uncaught Error",
            "Warning: Undefined variable $x"
        )));
        assert!(!shows_php_error(&XDEBUG_FATAL.replace(
            "Fatal error: Uncaught Error",
            "Deprecated: Creation of dynamic property"
        )));
    }

    #[test]
    fn a_page_that_now_shows_a_php_fatal_error_is_a_regression() {
        let with = |php_error: Option<bool>| {
            let mut p = probe(200, None, None);
            p.php_error = php_error;
            p
        };
        let r = regressions_http_probes(&[with(Some(false))], &[with(Some(true))]);
        assert!(
            r.len() == 1 && r[0].contains("HTTP 200 but the page shows a PHP fatal error"),
            "{r:?}"
        );
        // Already broken before the update: not compared, so not a regression.
        assert!(regressions_http_probes(&[with(Some(true))], &[with(Some(true))]).is_empty());
        assert_eq!(
            passing_probe_count(&[with(Some(true)), with(Some(false))]),
            1
        );
        // Still clean, or unknown (body unreadable): fine.
        assert!(regressions_http_probes(&[with(Some(false))], &[with(Some(false))]).is_empty());
        assert!(regressions_http_probes(&[with(Some(false))], &[with(None)]).is_empty());
    }

    #[test]
    fn a_baseline_saved_before_the_php_error_check_still_loads() {
        let old = r#"{"url":"http://127.0.0.1/a/","status":200,"error":null}"#;
        let p: HttpProbe = serde_json::from_str(old).unwrap();
        assert_eq!(p.php_error, None);
        assert!(probe_passes(&p));
        assert!(!serde_json::to_string(&p).unwrap().contains("php_error"));
    }

    #[test]
    fn a_served_page_with_a_fatal_error_and_http_200_fails_the_probe() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            let _ = socket.read(&mut request);
            let body =
                "<br />\n<b>Fatal error</b>:  Uncaught Error: Call to undefined function each()";
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        });
        let probes = probe_http(&[HttpProbeTarget::with_url(url)]);
        server.join().unwrap();
        assert_eq!(probes[0].status, Some(200));
        assert_eq!(probes[0].php_error, Some(true));
        assert!(!probe_passes(&probes[0]));
    }

    #[test]
    fn redirected_bodies_are_compared_and_longer_chains_are_incomplete() {
        fn capture(body: &str, destination_status: u16) -> HttpProbe {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            let body = body.to_owned();
            let server = std::thread::spawn(move || {
                for status in [302, destination_status] {
                    let (mut socket, _) = listener.accept().unwrap();
                    let mut request = [0; 2048];
                    assert!(socket.read(&mut request).unwrap() > 0);
                    write!(socket, "HTTP/1.1 {status} Fixture\r\nLocation: /page\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            });
            let result = probe_http(&[HttpProbeTarget::with_url(url)]).remove(0);
            server.join().unwrap();
            result
        }
        let before = capture("healthy", 200);
        assert!(probe_passes(&before));
        for body in [
            "<b>Fatal error</b>: Uncaught Error",
            "<b>Parse error</b>: syntax error",
        ] {
            let mut now = capture(body, 200);
            assert_eq!(now.redirect_status, Some(200));
            assert_eq!(now.php_error, Some(true));
            now.url = before.url.clone();
            now.redirect_to = before.redirect_to.clone();
            let regressions = regressions_http_probes(std::slice::from_ref(&before), &[now]);
            assert_eq!(regressions.len(), 1);
            assert!(regressions[0].contains("PHP fatal error"));
        }
        let mut chained = capture("redirect again", 302);
        assert!(!probe_passes(&chained));
        assert!(chained.error.as_deref().unwrap().contains("incomplete"));
        chained.url = before.url.clone();
        assert_eq!(regressions_http_probes(&[before], &[chained]).len(), 1);
    }

    #[test]
    fn redirect_targets_resolve_and_only_this_machine_is_followed() {
        let target = redirect_target(
            &HttpProbeTarget::with_url("http://127.0.0.1/shop/"),
            Some("/shop/wp-login.php"),
        )
        .unwrap();
        assert_eq!(target.as_str(), "http://127.0.0.1/shop/wp-login.php");
        let probe = HttpProbeTarget {
            url: "http://127.0.0.1/".into(),
            host_header: Some("shop.test".into()),
            body_contains: None,
        };
        assert!(is_local_target(
            &reqwest::Url::parse("https://shop.test/").unwrap(),
            &probe
        ));
        assert!(is_local_target(
            &reqwest::Url::parse("https://localhost/").unwrap(),
            &probe
        ));
        assert!(!is_local_target(
            &reqwest::Url::parse("https://accounts.example.com/").unwrap(),
            &probe
        ));
    }

    #[test]
    fn redirect_resolution_uses_the_effective_authority_and_honors_authority_changes() {
        let probe = HttpProbeTarget {
            url: "http://127.0.0.1:8088/start/".into(),
            host_header: Some("shop.test:80".into()),
            body_contains: None,
        };
        assert_eq!(
            redirect_target(&probe, Some("next")).unwrap().as_str(),
            "http://shop.test/start/next"
        );
        assert_eq!(
            redirect_target(&probe, Some("?next=1")).unwrap().as_str(),
            "http://shop.test/start/?next=1"
        );
        let other = redirect_target(&probe, Some("http://localhost:9000/other")).unwrap();
        assert_eq!(other.host_str(), Some("localhost"));
        assert_eq!(other.port(), Some(9000));
        assert!(is_local_target(&other, &probe));
        let remote = redirect_target(&probe, Some("//unrelated.example/path")).unwrap();
        assert!(!is_local_target(&remote, &probe));
        let ipv6 = HttpProbeTarget {
            host_header: Some("[::1]:8090".into()),
            ..probe
        };
        assert_eq!(
            redirect_target(&ipv6, Some("/next")).unwrap().as_str(),
            "http://[::1]:8090/next"
        );
    }

    #[test]
    fn saving_urls_never_replaces_a_damaged_probe_file() {
        let work =
            std::env::temp_dir().join(format!("xampp-health-save-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(work.join("cutover-wizard")).unwrap();
        let damaged = br#"{"probes":[{"url":"http://127.0.0.1/shop/","host_header":"shop.test""#;
        std::fs::write(health_probes_path(&work), damaged).unwrap();
        assert!(save_extra_health_urls(&work, &["http://127.0.0.1/blog/".into()]).is_err());
        assert_eq!(
            std::fs::read(health_probes_path(&work)).unwrap(),
            damaged,
            "left as it was"
        );
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn an_unreadable_probe_file_blocks_instead_of_dropping_its_urls() {
        let work =
            std::env::temp_dir().join(format!("xampp-health-file-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&work).unwrap();
        require_readable_probe_file(&work).unwrap();
        save_extra_health_urls(&work, &["http://127.0.0.1/shop/".into()]).unwrap();
        require_readable_probe_file(&work).unwrap();
        std::fs::write(health_probes_path(&work), "{ not json").unwrap();
        let error = require_readable_probe_file(&work).unwrap_err().to_string();
        let _ = std::fs::remove_dir_all(&work);
        assert!(error.contains("isn't valid"), "{error}");
    }
    use std::io::Write;

    #[test]
    fn a_reader_is_never_consumed_past_the_body_limit() {
        let mut reader = std::io::Cursor::new(vec![b'x'; MAX_HTTP_BODY_BYTES * 4]);
        assert!(!bounded_body_contains(&mut reader, "absent").unwrap());
        assert_eq!(reader.position(), MAX_HTTP_BODY_BYTES as u64);
    }

    #[test]
    fn content_length_and_chunked_responses_search_only_the_bounded_prefix() {
        for chunked in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = [0; 2048];
                let _ = socket.read(&mut request);
                let mut body = vec![b'x'; MAX_HTTP_BODY_BYTES * 2];
                body[..6].copy_from_slice(b"needle");
                if chunked {
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
                    for chunk in body.chunks(4096) {
                        if write!(socket, "{:x}\r\n", chunk.len())
                            .and_then(|_| socket.write_all(chunk))
                            .and_then(|_| socket.write_all(b"\r\n"))
                            .is_err()
                        {
                            break;
                        }
                    }
                    let _ = socket.write_all(b"0\r\n\r\n");
                } else {
                    let _ = write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(&body);
                }
            });
            let response = crate::local_http::client_builder()
                .build()
                .unwrap()
                .get(&url)
                .send()
                .unwrap();
            assert!(bounded_body_contains(response, "needle").unwrap());
            server.join().unwrap();
        }
    }

    #[test]
    fn incomplete_direct_responses_are_health_regressions_without_a_body_match() {
        for failure in ["length", "chunked", "timeout"] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = [0; 2048];
                assert!(socket.read(&mut request).unwrap() > 0);
                if failure == "chunked" {
                    socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n20\r\npartial").unwrap();
                } else {
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n<b>Fatal error</b>: fixture").unwrap();
                }
                if failure == "timeout" {
                    std::thread::sleep(HTTP_TIMEOUT + Duration::from_secs(1));
                }
            });
            let target = HttpProbeTarget {
                url: url.clone(),
                host_header: None,
                body_contains: None,
            };
            let after = probe_http(&[target]);
            server.join().unwrap();
            let mut before = probe(200, None, None);
            before.url = url;
            before.php_error = Some(false);
            assert_eq!(after[0].status, Some(200), "{failure}: {after:?}");
            assert!(after[0]
                .error
                .as_deref()
                .unwrap()
                .contains("response body could not be checked"));
            assert!(!probe_passes(&after[0]), "{failure}: {after:?}");
            assert_eq!(
                regressions_http_probes(&[before], &after).len(),
                1,
                "{failure}"
            );
        }
    }
}

/// MariaDB sends a handshake (or an error packet) as soon as a client connects.
pub fn probe_db_endpoint(ep: &Endpoint) -> DbProbe {
    let port = ep.port;
    let mut last_err = String::new();
    for addr in ep.probe_addrs() {
        let result = probe_db_at(addr);
        if result.responding {
            return DbProbe {
                host: result.host,
                port,
                responding: true,
                detail: result.detail,
            };
        }
        last_err = result.detail;
    }
    DbProbe {
        host: Some(ep.host),
        port,
        responding: false,
        detail: last_err,
    }
}

fn probe_db_at(addr: SocketAddr) -> DbProbe {
    let port = addr.port();
    let result = (|| -> std::io::Result<String> {
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        let mut header = [0u8; 5];
        stream.read_exact(&mut header)?;
        match header[4] {
            0x0a => Ok("handshake received".into()),
            0xff => Ok("server answered with an error packet (it is running)".into()),
            other => Err(std::io::Error::other(format!(
                "unexpected first byte 0x{other:02x}"
            ))),
        }
    })();
    match result {
        Ok(detail) => DbProbe {
            host: Some(addr.ip()),
            port,
            responding: true,
            detail,
        },
        Err(e) => DbProbe {
            host: Some(addr.ip()),
            port,
            responding: false,
            detail: e.to_string(),
        },
    }
}

pub fn capture(production_root: &Path, work_root: &Path) -> Result<HealthSnapshot> {
    let targets = health_targets(production_root, work_root)?;
    let listens = parse_apache_listen_endpoints(production_root);
    let apache_listen_endpoints = listens
        .iter()
        .map(|e| format!("{}:{}", e.host, e.port))
        .collect();
    let db = parse_mariadb_endpoint(production_root);
    Ok(capture_with(&targets, &db, apache_listen_endpoints))
}

fn capture_with(
    targets: &[HttpProbeTarget],
    db_ep: &Endpoint,
    apache_listen_endpoints: Vec<String>,
) -> HealthSnapshot {
    let http = probe_http(targets);
    let weak_http_baseline = http.iter().filter(|p| probe_passes(p)).count() == 0;
    HealthSnapshot {
        taken_at: Utc::now(),
        http,
        db: probe_db_endpoint(db_ep),
        weak_http_baseline,
        apache_listen_endpoints,
        mariadb_endpoint_note: Some(format!("{}:{}", db_ep.host, db_ep.port)),
    }
}

/// Re-probes the baseline's own targets so both sides compare the same URLs.
pub fn recheck(baseline: &HealthSnapshot) -> HealthSnapshot {
    let targets: Vec<HttpProbeTarget> = baseline
        .http
        .iter()
        .map(|p| HttpProbeTarget {
            url: p.url.clone(),
            host_header: p.host_header.clone(),
            body_contains: p.required_body_contains.clone(),
        })
        .collect();
    let host = baseline
        .db
        .host
        .or_else(|| {
            baseline
                .mariadb_endpoint_note
                .as_deref()
                .and_then(|note| note.rsplit_once(':'))
                .and_then(|(host, _)| host.parse().ok())
        })
        .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    let db_ep = Endpoint {
        host,
        port: baseline.db.port,
    };
    let snap = capture_with(&targets, &db_ep, baseline.apache_listen_endpoints.clone());
    HealthSnapshot {
        weak_http_baseline: baseline.weak_http_baseline,
        mariadb_endpoint_note: baseline.mariadb_endpoint_note.clone(),
        ..snap
    }
}

fn probe_key(p: &HttpProbe) -> (String, Option<String>, Option<String>) {
    (
        p.url.clone(),
        p.host_header.clone(),
        p.required_body_contains.clone(),
    )
}

/// HTTP-only regressions (for rollback policy).
pub fn regressions_http(baseline: &HealthSnapshot, current: &HealthSnapshot) -> Vec<String> {
    if baseline.weak_http_baseline {
        return Vec::new();
    }
    regressions_http_probes(&baseline.http, &current.http)
}

/// How many probes in a baseline loaded: what a later comparison can check.
pub(crate) fn passing_probe_count(baseline: &[HttpProbe]) -> usize {
    baseline.iter().filter(|p| probe_passes(p)).count()
}

pub(crate) fn regressions_http_probes(
    baseline: &[HttpProbe],
    current: &[HttpProbe],
) -> Vec<String> {
    let mut out = Vec::new();
    for before in baseline.iter().filter(|p| probe_passes(p)) {
        let key = probe_key(before);
        let now = current.iter().find(|p| probe_key(p) == key);
        let still_ok = now.is_some_and(probe_passes);
        if let Some(why) = now
            .filter(|_| still_ok)
            .and_then(|now| redirect_regression(before, now))
        {
            let label = match &before.host_header {
                Some(h) => format!("{} (Host: {})", before.url, h),
                None => before.url.clone(),
            };
            out.push(format!("{label}: {why}"));
            continue;
        }
        if !still_ok {
            let label = match &before.host_header {
                Some(h) => format!("{} (Host: {})", before.url, h),
                None => before.url.clone(),
            };
            let now_desc = match now {
                Some(p) if !is_ok_status(p.status) => match p.status {
                    Some(s) => format!("HTTP {s}"),
                    None => p.error.clone().unwrap_or_else(|| "not checked".into()),
                },
                Some(p) if p.php_error == Some(true) => format!(
                    "HTTP {} but the page shows a PHP fatal error",
                    p.status.unwrap_or_default()
                ),
                Some(p) if p.error.is_some() => p.error.clone().unwrap_or_default(),
                Some(p) if p.required_body_contains.is_some() => {
                    "body no longer contains the required substring".into()
                }
                Some(p) => format!("HTTP {}", p.status.unwrap_or_default()),
                None => "not checked".into(),
            };
            let was = if before.required_body_contains.is_some() {
                format!("HTTP {} with body match", before.status.unwrap_or_default())
            } else {
                format!("HTTP {}", before.status.unwrap_or_default())
            };
            out.push(format!("{label}: was {was}, now {now_desc}"));
        }
    }
    out
}

/// HTTPS pages on this computer that now answer with a different
/// certificate than at baseline. A warning, not a regression: the page still
/// loads for the probe, but browsers may now refuse it, for example when the
/// site's own certificate wasn't carried across and XAMPP's stock one is
/// served instead (pass 30 L3). A baseline taken before fingerprints were
/// recorded has nothing to compare.
pub fn certificate_changes(baseline: &[HttpProbe], current: &[HttpProbe]) -> Vec<String> {
    baseline
        .iter()
        .filter_map(|before| {
            let was = before.certificate_sha256.as_deref()?;
            let key = probe_key(before);
            let now = current
                .iter()
                .find(|p| probe_key(p) == key)?
                .certificate_sha256
                .as_deref()?;
            if was.eq_ignore_ascii_case(now) {
                return None;
            }
            let label = match &before.host_header {
                Some(h) => format!("{} (Host: {})", before.url, h),
                None => before.url.clone(),
            };
            Some(format!(
                "{label}: answers with a different HTTPS certificate than before the upgrade, so browsers may \
                 warn about or refuse it. If the site had its own certificate, carry apache\\conf\\ssl.crt and \
                 ssl.key across (or set up Local HTTPS again)"
            ))
        })
        .collect()
}

pub fn regressions_db(baseline: &HealthSnapshot, current: &HealthSnapshot) -> Vec<String> {
    let mut out = Vec::new();
    if baseline.db.responding && !current.db.responding {
        out.push(format!(
            "MariaDB on port {} was responding, now: {}",
            current.db.port, current.db.detail
        ));
    }
    out
}

pub fn regressions(baseline: &HealthSnapshot, current: &HealthSnapshot) -> Vec<String> {
    let mut out = regressions_http(baseline, current);
    out.extend(regressions_db(baseline, current));
    out
}

/// When the baseline had no working HTTP URLs, post-cutover health must still
/// prove the operator's declared URLs work (or at least one probe answers).
pub fn weak_baseline_post_cutover_failures(
    baseline: &HealthSnapshot,
    current: &HealthSnapshot,
    work_root: &Path,
) -> Option<String> {
    if !baseline.weak_http_baseline {
        return None;
    }
    let configured = configured_health_probe_urls(work_root);
    if !configured.is_empty() {
        let failures = probe_urls_not_ok(work_root);
        if failures.is_empty() {
            return None;
        }
        return Some(format!(
            "weak baseline: every URL in health-probes.json must answer 2xx/3xx after cutover: {}",
            failures.join("; ")
        ));
    }
    if current.responding_urls() == 0 {
        return Some(
            "weak baseline: no configured health-probes.json URLs and no probe returned 2xx/3xx after cutover; \
             add site URLs to health-probes.json, re-capture baseline, acknowledge, or roll back"
                .into(),
        );
    }
    None
}

fn probe_urls_not_ok(work_root: &Path) -> Vec<String> {
    let targets: Vec<HttpProbeTarget> = load_health_probe_specs(work_root)
        .into_iter()
        .map(|spec| HttpProbeTarget {
            url: spec.url,
            host_header: spec.host_header,
            body_contains: spec.body_contains,
        })
        .collect();
    probe_http(&targets)
        .into_iter()
        .filter(|p| !probe_passes(p))
        .map(|p| {
            let detail = p
                .error
                .clone()
                .or_else(|| p.status.map(|s| format!("HTTP {s}")))
                .unwrap_or_else(|| "no response".into());
            format!("{}: {detail}", p.url)
        })
        .collect()
}

pub fn save(snapshot: &HealthSnapshot, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::safety_io::atomic_write(path, serde_json::to_string_pretty(snapshot)?.as_bytes())?;
    Ok(())
}

pub fn load(path: &Path) -> Result<HealthSnapshot> {
    let raw = std::fs::read_to_string(path).map_err(|e| {
        MigrateError::Other(format!(
            "failed to read health baseline {}: {e}",
            path.display()
        ))
    })?;
    Ok(serde_json::from_str(&raw)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_rechecks_keep_the_baselines_ipv6_endpoint_after_reload() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("[::1]:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let mut served = 0;
            while served < 3 && std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.write_all(&[1, 0, 0, 0, 0x0a]).unwrap();
                        served += 1;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    Err(e) => panic!("{e}"),
                }
            }
            served
        });
        let baseline = capture_with(
            &[],
            &Endpoint {
                host: addr.ip(),
                port: addr.port(),
            },
            vec![],
        );
        let mut saved = serde_json::to_value(&baseline).unwrap();
        let reloaded: HealthSnapshot = serde_json::from_value(saved.clone()).unwrap();
        let current = recheck(&reloaded);
        // Existing snapshots have no host field, but recorded this endpoint note.
        saved["db"].as_object_mut().unwrap().remove("host");
        let legacy: HealthSnapshot = serde_json::from_value(saved).unwrap();
        let legacy_current = recheck(&legacy);
        assert_eq!(server.join().unwrap(), 3);
        assert_eq!(baseline.db.host, Some(addr.ip()));
        assert!(baseline.db.responding && current.db.responding && legacy_current.db.responding);
        assert!(regressions_db(&baseline, &current).is_empty());
    }
    use std::io::Write;
    use std::net::TcpListener;

    fn snapshot(http: Vec<(&str, Option<u16>)>, db: bool) -> HealthSnapshot {
        HealthSnapshot {
            taken_at: Utc::now(),
            http: http
                .into_iter()
                .map(|(u, s)| HttpProbe {
                    url: u.into(),
                    host_header: None,
                    status: s,
                    error: if s.is_none() {
                        Some("connection refused".into())
                    } else {
                        None
                    },
                    required_body_contains: None,
                    body_contains_match: None,
                    redirect_to: None,
                    redirect_status: None,
                    php_error: None,
                    certificate_sha256: None,
                })
                .collect(),
            db: DbProbe {
                host: None,
                port: 3306,
                responding: db,
                detail: String::new(),
            },
            weak_http_baseline: false,
            apache_listen_endpoints: Vec::new(),
            mariadb_endpoint_note: None,
        }
    }

    #[test]
    fn regression_when_a_working_url_breaks_or_db_stops() {
        let before = snapshot(
            vec![
                ("/", Some(200)),
                ("/shop/", Some(302)),
                ("/old/", Some(404)),
            ],
            true,
        );
        let after = snapshot(
            vec![("/", Some(500)), ("/shop/", None), ("/old/", Some(500))],
            false,
        );
        let r = regressions(&before, &after);
        assert_eq!(r.len(), 3, "{r:?}");
        assert!(r[0].contains("was HTTP 200") && r[0].contains("HTTP 500"));
        assert!(r[1].contains("connection refused"));
        assert!(r[2].contains("MariaDB"));
    }

    #[test]
    fn no_regression_when_everything_still_works_or_was_already_broken() {
        let before = snapshot(
            vec![("/", Some(200)), ("/old/", Some(404)), ("/down/", None)],
            false,
        );
        let after = snapshot(
            vec![("/", Some(204)), ("/old/", Some(500)), ("/down/", None)],
            false,
        );
        assert!(regressions(&before, &after).is_empty());
        // A page that loaded and now only redirects is a regression (PREP F7).
        let redirected = snapshot(
            vec![("/", Some(301)), ("/old/", Some(500)), ("/down/", None)],
            false,
        );
        assert_eq!(regressions(&before, &redirected).len(), 1);
    }

    #[test]
    fn health_probe_url_rejects_non_loopback_by_default() {
        let err = validate_health_probe_url("http://192.168.1.1/").unwrap_err();
        assert!(err.to_string().contains("not loopback"), "{err}");
    }

    #[test]
    fn health_probe_url_accepts_loopback() {
        validate_health_probe_url("http://127.0.0.1/dashboard/").unwrap();
        validate_health_probe_url("http://localhost/").unwrap();
        // The URL parser keeps IPv6 hosts in brackets.
        validate_health_probe_url("http://[::1]/").unwrap();
        validate_health_probe_url("https://[0:0:0:0:0:0:0:1]:8443/shop/").unwrap();
        assert!(validate_health_probe_url("http://[::2]/").is_err());
        assert!(validate_health_probe_url("http://[2001:db8::1]/").is_err());
    }

    #[test]
    fn weak_baseline_post_cutover_requires_configured_urls() {
        let mut before = snapshot(vec![("/", None)], true);
        before.weak_http_baseline = true;
        let after = snapshot(vec![("/", None)], true);
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-health-weak-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(work.join("cutover-wizard")).unwrap();
        crate::health::save_extra_health_urls(&work, &["http://127.0.0.1/missing/".into()])
            .unwrap();
        let msg = weak_baseline_post_cutover_failures(&before, &after, &work)
            .expect("configured URL should be checked");
        assert!(msg.contains("health-probes.json"), "{msg}");
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn weak_baseline_skips_http_regressions() {
        let mut before = snapshot(vec![("/", Some(200))], true);
        before.weak_http_baseline = true;
        let after = snapshot(vec![("/", Some(500))], true);
        assert!(regressions_http(&before, &after).is_empty());
        assert!(regressions_db(&before, &after).is_empty());
    }

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-toolbox-health-{tag}-{nanos}"))
    }

    #[test]
    fn targets_cover_root_and_site_folders_only() {
        let root = temp_root("targets");
        let htdocs = root.join("htdocs");
        for (dir, file) in [
            ("blog", "wp-config.php"),
            ("my shop", "index.php"),
            ("assets", "logo.png"),
        ] {
            std::fs::create_dir_all(htdocs.join(dir)).unwrap();
            std::fs::write(htdocs.join(dir).join(file), "x").unwrap();
        }
        let targets = health_targets(&root, &root).unwrap();
        let urls = targets.iter().map(|t| t.url.clone()).collect::<Vec<_>>();
        assert!(urls.contains(&"http://127.0.0.1/".to_string()));
        assert!(urls.contains(&"http://localhost/dashboard/".to_string()));
        assert!(urls.contains(&"http://127.0.0.1/blog/".to_string()));
        assert!(urls.contains(&"http://127.0.0.1/my%20shop/".to_string()));
        assert!(!urls.iter().any(|u| u.contains("assets")));
        assert!(
            targets
                .iter()
                .any(|t| t.url.contains("/blog/") && t.host_header.as_deref() == Some("localhost")),
            "{targets:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn targets_follow_a_non_default_listen_port() {
        let root = temp_root("port");
        let conf = root.join("apache\\conf");
        std::fs::create_dir_all(&conf).unwrap();
        std::fs::write(
            conf.join("httpd.conf"),
            "# Listen 12.34.56.78:80\r\nListen 8081\r\n",
        )
        .unwrap();
        assert_eq!(
            health_targets(&root, &root).unwrap()[0].url,
            "http://127.0.0.1:8081/"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn targets_include_vhost_server_name_with_host_header() {
        let root = temp_root("vhost");
        let extra = root.join("apache\\conf\\extra");
        std::fs::create_dir_all(&extra).unwrap();
        std::fs::write(
            extra.join("httpd-vhosts.conf"),
            "<VirtualHost *:80>\r\nServerName shop.example.test\r\n</VirtualHost>\r\n",
        )
        .unwrap();
        std::fs::write(root.join("apache\\conf\\httpd.conf"), "Listen 80\r\n").unwrap();
        let targets = health_targets(&root, &root).unwrap();
        assert!(
            targets
                .iter()
                .any(|t| t.host_header.as_deref() == Some("shop.example.test")),
            "{targets:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn db_probe_recognizes_a_handshake_and_a_closed_port() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let _ = s.write_all(&[0x4a, 0x00, 0x00, 0x00, 0x0a, b'1', b'0']);
            }
        });
        assert!(probe_db_endpoint(&Endpoint::loopback(port)).responding);

        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        drop(closed);
        assert!(!probe_db_endpoint(&Endpoint::loopback(closed_port)).responding);
    }

    #[test]
    fn http_probe_records_status_without_following_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let _ = s.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: https://example.invalid/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        let probes = probe_http(&[HttpProbeTarget::with_url(format!(
            "http://127.0.0.1:{port}/"
        ))]);
        assert_eq!(probes[0].status, Some(302));
    }

    #[test]
    fn sites_in_an_included_conf_of_the_operators_own_are_probed() {
        let root = std::env::temp_dir().join(format!(
            "xampp-health-includes-{:016x}",
            rand::random::<u64>()
        ));
        let conf = root.join("apache").join("conf");
        std::fs::create_dir_all(conf.join("extra")).unwrap();
        std::fs::create_dir_all(conf.join("sites.d")).unwrap();
        std::fs::write(
            conf.join("httpd.conf"),
            "ServerName localhost:80\nInclude conf/extra/httpd-mysites.conf\nIncludeOptional \"conf/sites.d/*.conf\"\n\
             Include conf/extra/httpd-ssl.conf\n#Include conf/extra/commented.conf\n",
        )
        .unwrap();
        std::fs::write(
            conf.join("extra/httpd-mysites.conf"),
            "<VirtualHost *:80>\nServerName shop.test\nServerAlias www.shop.test\n</VirtualHost>\nInclude conf/extra/nested.conf\n",
        )
        .unwrap();
        std::fs::write(conf.join("extra/nested.conf"), "ServerName nested.test\n").unwrap();
        std::fs::write(conf.join("sites.d/a.conf"), "ServerName blog.test:8080\n").unwrap();
        std::fs::write(conf.join("sites.d/a.txt"), "ServerName ignored.test\n").unwrap();
        std::fs::write(
            conf.join("extra/httpd-ssl.conf"),
            "ServerName www.example.com:443\n",
        )
        .unwrap();
        std::fs::write(
            conf.join("extra/commented.conf"),
            "ServerName commented.test\n",
        )
        .unwrap();
        let names = vhost_server_names(&root);
        assert_eq!(
            names,
            ["blog.test", "nested.test", "shop.test", "www.shop.test"],
            "{names:?}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_include_loop_is_followed_once() {
        let root =
            std::env::temp_dir().join(format!("xampp-health-loop-{:016x}", rand::random::<u64>()));
        let conf = root.join("apache").join("conf");
        std::fs::create_dir_all(&conf).unwrap();
        std::fs::write(conf.join("httpd.conf"), "Include conf/a.conf\n").unwrap();
        std::fs::write(
            conf.join("a.conf"),
            "ServerName a.test\nInclude conf/httpd.conf\n",
        )
        .unwrap();
        assert_eq!(vhost_server_names(&root), ["a.test"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
