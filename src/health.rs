//! Production health baseline (taken while production is still live) and
//! the post-cutover comparison against it. `httpd -t` and `sc query` only
//! prove the config parses and the services run, not that the sites work.

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use crate::error::{MigrateError, Result};

const MAX_SITE_URLS: usize = 40;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const DB_PORT: u16 = 3306;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HttpProbe {
    pub url: String,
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
}

impl HealthSnapshot {
    pub fn responding_urls(&self) -> usize {
        self.http.iter().filter(|p| is_ok_status(p.status)).count()
    }
}

fn is_ok_status(status: Option<u16>) -> bool {
    matches!(status, Some(s) if (200..400).contains(&s))
}

/// `http://localhost[:port]/` plus one URL per top-level htdocs folder that
/// looks like a site. Requests hit Apache's default vhost; name-based
/// vhosts aren't covered.
pub fn health_targets(production_root: &Path) -> Vec<String> {
    let base = match listen_port(production_root) {
        80 => "http://localhost".to_string(),
        port => format!("http://localhost:{port}"),
    };
    let mut urls = vec![format!("{base}/")];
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
    urls.extend(
        sites
            .into_iter()
            .take(MAX_SITE_URLS)
            .map(|name| format!("{base}/{}/", percent_encode_segment(&name))),
    );
    urls
}

/// First `Listen` port in production's httpd.conf, else 80.
fn listen_port(production_root: &Path) -> u16 {
    let text = std::fs::read_to_string(production_root.join("apache\\conf\\httpd.conf")).unwrap_or_default();
    let re = Regex::new(r"(?m)^[ \t]*Listen[ \t]+(?:\S+:)?(\d+)").unwrap();
    re.captures(&text)
        .and_then(|c| c[1].parse().ok())
        .unwrap_or(80)
}

fn percent_encode_segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn probe_http(urls: &[String]) -> Vec<HttpProbe> {
    let client = reqwest::blocking::Client::builder()
        // Redirects are recorded, not followed: a 301 to https or another
        // host is still "Apache answered".
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .build();
    let client = match client {
        Ok(c) => c,
        Err(e) => {
            return urls
                .iter()
                .map(|u| HttpProbe {
                    url: u.clone(),
                    status: None,
                    error: Some(e.to_string()),
                })
                .collect()
        }
    };
    urls.iter()
        .map(|url| match client.get(url).send() {
            Ok(resp) => HttpProbe {
                url: url.clone(),
                status: Some(resp.status().as_u16()),
                error: None,
            },
            Err(e) => HttpProbe {
                url: url.clone(),
                status: None,
                error: Some(e.to_string()),
            },
        })
        .collect()
}

/// MariaDB sends a handshake (or an error packet, e.g. host not allowed)
/// as soon as a client connects, so this needs no credentials. Either
/// means the server is up and answering.
pub fn probe_db(port: u16) -> DbProbe {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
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

pub fn capture(production_root: &Path) -> HealthSnapshot {
    capture_with(&health_targets(production_root), DB_PORT)
}

fn capture_with(urls: &[String], db_port: u16) -> HealthSnapshot {
    HealthSnapshot {
        taken_at: Utc::now(),
        http: probe_http(urls),
        db: probe_db(db_port),
    }
}

/// Re-probes the baseline's own targets so both sides compare the same URLs.
pub fn recheck(baseline: &HealthSnapshot) -> HealthSnapshot {
    let urls: Vec<String> = baseline.http.iter().map(|p| p.url.clone()).collect();
    capture_with(&urls, baseline.db.port)
}

/// Things that worked in the baseline and don't now. A URL that wasn't
/// answering 2xx/3xx before isn't held against the cutover.
pub fn regressions(baseline: &HealthSnapshot, current: &HealthSnapshot) -> Vec<String> {
    let mut out = Vec::new();
    for before in baseline.http.iter().filter(|p| is_ok_status(p.status)) {
        let now = current.http.iter().find(|p| p.url == before.url);
        let still_ok = now.is_some_and(|p| is_ok_status(p.status));
        if !still_ok {
            let now_desc = match now {
                Some(HttpProbe { status: Some(s), .. }) => format!("HTTP {s}"),
                Some(HttpProbe { error: Some(e), .. }) => e.clone(),
                _ => "not checked".into(),
            };
            out.push(format!(
                "{}: was HTTP {}, now {now_desc}",
                before.url,
                before.status.unwrap_or_default()
            ));
        }
    }
    if baseline.db.responding && !current.db.responding {
        out.push(format!(
            "MariaDB on port {} was responding, now: {}",
            current.db.port, current.db.detail
        ));
    }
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
                    status: s,
                    error: if s.is_none() { Some("connection refused".into()) } else { None },
                })
                .collect(),
            db: DbProbe {
                port: 3306,
                responding: db,
                detail: String::new(),
            },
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
        let urls = health_targets(&root);
        assert_eq!(
            urls,
            vec![
                "http://localhost/".to_string(),
                "http://localhost/blog/".to_string(),
                "http://localhost/my%20shop/".to_string(),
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
        assert_eq!(health_targets(&root)[0], "http://localhost:8081/");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn db_probe_recognizes_a_handshake_and_a_closed_port() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                // 3-byte length, sequence id, protocol version 10, ...
                let _ = s.write_all(&[0x4a, 0x00, 0x00, 0x00, 0x0a, b'1', b'0']);
            }
        });
        assert!(probe_db(port).responding);

        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        drop(closed);
        assert!(!probe_db(closed_port).responding);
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
        let probes = probe_http(&[format!("http://127.0.0.1:{port}/")]);
        assert_eq!(probes[0].status, Some(302));
    }
}
