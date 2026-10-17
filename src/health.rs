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
use crate::production_endpoints::{parse_apache_listen_endpoints, parse_mariadb_endpoint, Endpoint};

const MAX_SITE_URLS: usize = 40;
const MAX_VHOST_NAMES: usize = 30;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct HttpProbeTarget {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_header: Option<String>,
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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DbProbe {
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
}

impl HealthSnapshot {
    pub fn responding_urls(&self) -> usize {
        self.http.iter().filter(|p| is_ok_status(p.status)).count()
    }
}

fn is_ok_status(status: Option<u16>) -> bool {
    matches!(status, Some(s) if (200..400).contains(&s))
}

pub fn health_probes_path(work_root: &Path) -> PathBuf {
    work_root.join("cutover-wizard").join("health-probes.json")
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct HealthProbesFile {
    #[serde(default)]
    urls: Vec<String>,
}

pub fn load_extra_health_urls(work_root: &Path) -> Vec<String> {
    let path = health_probes_path(work_root);
    if !path.is_file() {
        return Vec::new();
    }
    let raw = std::fs::read_to_string(&path).unwrap_or_default();
    serde_json::from_str::<HealthProbesFile>(&raw)
        .map(|f| f.urls)
        .unwrap_or_default()
}

pub fn save_extra_health_urls(work_root: &Path, urls: &[String]) -> Result<()> {
    let path = health_probes_path(work_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = HealthProbesFile {
        urls: urls.to_vec(),
    };
    std::fs::write(path, serde_json::to_string_pretty(&file)?)?;
    Ok(())
}

/// Default vhost URLs plus name-based vhosts (`Host` header) and optional extras.
pub fn health_targets(production_root: &Path, extra_urls: &[String]) -> Vec<HttpProbeTarget> {
    let listens = parse_apache_listen_endpoints(production_root);
    let primary_port = listens
        .iter()
        .find(|e| e.port == 80)
        .map(|e| e.port)
        .or_else(|| listens.first().map(|e| e.port))
        .unwrap_or(80);
    let base = match primary_port {
        80 => "http://127.0.0.1".to_string(),
        port => format!("http://127.0.0.1:{port}"),
    };

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |t: HttpProbeTarget| {
        if seen.insert((t.url.clone(), t.host_header.clone())) {
            out.push(t);
        }
    };

    push(HttpProbeTarget {
        url: format!("{base}/"),
        host_header: None,
    });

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
    for name in sites.into_iter().take(MAX_SITE_URLS) {
        push(HttpProbeTarget {
            url: format!("{base}/{}/", percent_encode_segment(&name)),
            host_header: None,
        });
    }

    for name in vhost_server_names(production_root).into_iter().take(MAX_VHOST_NAMES) {
        let port = vhost_port_for_name(&name, primary_port);
        let url = match port {
            80 => "http://127.0.0.1/".to_string(),
            p => format!("http://127.0.0.1:{p}/"),
        };
        push(HttpProbeTarget {
            url,
            host_header: Some(host_name_only(&name)),
        });
    }

    for url in extra_urls {
        let u = url.trim();
        if u.is_empty() {
            continue;
        }
        push(HttpProbeTarget {
            url: u.to_string(),
            host_header: None,
        });
    }

    out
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

fn vhost_server_names(production_root: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for rel in apache_config_files_to_scan(production_root) {
        let text = std::fs::read_to_string(production_root.join(rel)).unwrap_or_default();
        names.extend(parse_server_names(&text));
    }
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter(|n| {
            let h = host_name_only(n).to_lowercase();
            !h.is_empty() && h != "localhost" && !h.starts_with("localhost:")
        })
        .collect()
}

fn apache_config_files_to_scan(production_root: &Path) -> Vec<&'static str> {
    let mut files = vec!["apache\\conf\\httpd.conf", "apache\\conf\\extra\\httpd-vhosts.conf"];
    let main = std::fs::read_to_string(production_root.join("apache\\conf\\httpd.conf")).unwrap_or_default();
    if main.contains("httpd-vhosts.conf") && !files.contains(&"apache\\conf\\extra\\httpd-vhosts.conf") {
        files.push("apache\\conf\\extra\\httpd-vhosts.conf");
    }
    files
}

fn parse_server_names(text: &str) -> Vec<String> {
    let re = Regex::new(r"(?im)^[ \t]*Server(?:Name|Alias)[ \t]+(\S+)").unwrap();
    re.captures_iter(text)
        .map(|c| c[1].to_string())
        .collect()
}

fn percent_encode_segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn probe_http(targets: &[HttpProbeTarget]) -> Vec<HttpProbe> {
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .build();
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
                })
                .collect()
        }
    };
    targets
        .iter()
        .map(|t| {
            let mut req = client.get(&t.url);
            if let Some(host) = &t.host_header {
                req = req.header("Host", host);
            }
            match req.send() {
                Ok(resp) => HttpProbe {
                    url: t.url.clone(),
                    host_header: t.host_header.clone(),
                    status: Some(resp.status().as_u16()),
                    error: None,
                },
                Err(e) => HttpProbe {
                    url: t.url.clone(),
                    host_header: t.host_header.clone(),
                    status: None,
                    error: Some(e.to_string()),
                },
            }
        })
        .collect()
}

/// MariaDB sends a handshake (or an error packet) as soon as a client connects.
pub fn probe_db_endpoint(ep: &Endpoint) -> DbProbe {
    let port = ep.port;
    let mut last_err = String::new();
    for addr in ep.probe_addrs() {
        let result = probe_db_at(addr);
        if result.responding {
            return DbProbe {
                port,
                responding: true,
                detail: result.detail,
            };
        }
        last_err = result.detail;
    }
    DbProbe {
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
            other => Err(std::io::Error::other(format!("unexpected first byte 0x{other:02x}"))),
        }
    })();
    match result {
        Ok(detail) => DbProbe {
            port,
            responding: true,
            detail,
        },
        Err(e) => DbProbe {
            port,
            responding: false,
            detail: e.to_string(),
        },
    }
}

pub fn capture(production_root: &Path, extra_urls: &[String]) -> HealthSnapshot {
    let targets = health_targets(production_root, extra_urls);
    let db = parse_mariadb_endpoint(production_root);
    capture_with(&targets, &db)
}

fn capture_with(targets: &[HttpProbeTarget], db_ep: &Endpoint) -> HealthSnapshot {
    let http = probe_http(targets);
    let weak_http_baseline = http.iter().filter(|p| is_ok_status(p.status)).count() == 0;
    HealthSnapshot {
        taken_at: Utc::now(),
        http,
        db: probe_db_endpoint(db_ep),
        weak_http_baseline,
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
        })
        .collect();
    let db_ep = Endpoint::loopback(baseline.db.port);
    let snap = capture_with(&targets, &db_ep);
    HealthSnapshot {
        weak_http_baseline: baseline.weak_http_baseline,
        ..snap
    }
}

fn probe_key(p: &HttpProbe) -> (String, Option<String>) {
    (p.url.clone(), p.host_header.clone())
}

/// HTTP-only regressions (for rollback policy).
pub fn regressions_http(baseline: &HealthSnapshot, current: &HealthSnapshot) -> Vec<String> {
    if baseline.weak_http_baseline {
        return Vec::new();
    }
    let mut out = Vec::new();
    for before in baseline.http.iter().filter(|p| is_ok_status(p.status)) {
        let key = probe_key(before);
        let now = current.http.iter().find(|p| probe_key(p) == key);
        let still_ok = now.is_some_and(|p| is_ok_status(p.status));
        if !still_ok {
            let label = match &before.host_header {
                Some(h) => format!("{} (Host: {})", before.url, h),
                None => before.url.clone(),
            };
            let now_desc = match now {
                Some(HttpProbe { status: Some(s), .. }) => format!("HTTP {s}"),
                Some(HttpProbe { error: Some(e), .. }) => e.clone(),
                _ => "not checked".into(),
            };
            out.push(format!("{label}: was HTTP {}, now {now_desc}", before.status.unwrap_or_default()));
        }
    }
    out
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

pub fn save(snapshot: &HealthSnapshot, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(snapshot)?)?;
    Ok(())
}

pub fn load(path: &Path) -> Result<HealthSnapshot> {
    let raw = std::fs::read_to_string(path).map_err(|e| {
        MigrateError::Other(format!("failed to read health baseline {}: {e}", path.display()))
    })?;
    Ok(serde_json::from_str(&raw)?)
}

#[cfg(test)]
mod tests {
    use super::*;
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
                    error: if s.is_none() { Some("connection refused".into()) } else { None },
                })
                .collect(),
            db: DbProbe {
                port: 3306,
                responding: db,
                detail: String::new(),
            },
            weak_http_baseline: false,
        }
    }

    #[test]
    fn regression_when_a_working_url_breaks_or_db_stops() {
        let before = snapshot(vec![("/", Some(200)), ("/shop/", Some(302)), ("/old/", Some(404))], true);
        let after = snapshot(vec![("/", Some(500)), ("/shop/", None), ("/old/", Some(500))], false);
        let r = regressions(&before, &after);
        assert_eq!(r.len(), 3, "{r:?}");
        assert!(r[0].contains("was HTTP 200, now HTTP 500"));
        assert!(r[1].contains("connection refused"));
        assert!(r[2].contains("MariaDB"));
    }

    #[test]
    fn no_regression_when_everything_still_works_or_was_already_broken() {
        let before = snapshot(vec![("/", Some(200)), ("/old/", Some(404)), ("/down/", None)], false);
        let after = snapshot(vec![("/", Some(301)), ("/old/", Some(500)), ("/down/", None)], false);
        assert!(regressions(&before, &after).is_empty());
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
        std::env::temp_dir().join(format!("xampp-migrate-health-{tag}-{nanos}"))
    }

    #[test]
    fn targets_cover_root_and_site_folders_only() {
        let root = temp_root("targets");
        let htdocs = root.join("htdocs");
        for (dir, file) in [("blog", "wp-config.php"), ("my shop", "index.php"), ("assets", "logo.png")] {
            std::fs::create_dir_all(htdocs.join(dir)).unwrap();
            std::fs::write(htdocs.join(dir).join(file), "x").unwrap();
        }
        let urls = health_targets(&root, &[])
            .into_iter()
            .map(|t| t.url)
            .collect::<Vec<_>>();
        assert_eq!(
            urls,
            vec![
                "http://127.0.0.1/".to_string(),
                "http://127.0.0.1/blog/".to_string(),
                "http://127.0.0.1/my%20shop/".to_string(),
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn targets_follow_a_non_default_listen_port() {
        let root = temp_root("port");
        let conf = root.join("apache\\conf");
        std::fs::create_dir_all(&conf).unwrap();
        std::fs::write(conf.join("httpd.conf"), "# Listen 12.34.56.78:80\r\nListen 8081\r\n").unwrap();
        assert_eq!(health_targets(&root, &[])[0].url, "http://127.0.0.1:8081/");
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
        let targets = health_targets(&root, &[]);
        assert!(
            targets.iter().any(|t| t.host_header.as_deref() == Some("shop.example.test")),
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
        let probes = probe_http(&[HttpProbeTarget {
            url: format!("http://127.0.0.1:{port}/"),
            host_header: None,
        }]);
        assert_eq!(probes[0].status, Some(302));
    }
}
