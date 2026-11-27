//! What the Tomcat switch watches before and after: Tomcat's own HTTP
//! connector (its `/` and each own web app) and the Apache paths that proxy
//! to it. A page that answered 2xx/3xx before and doesn't now is a
//! regression, as in the full upgrade's health check; a page that already
//! failed before is not compared.
use serde::{Deserialize, Serialize};
use std::path::Path;

use super::env::Env;
use super::server_xml;
use super::test_instance::context_path;

const MAX_PROXIED: usize = 20;
const MAX_CONFIG_BYTES: u64 = 1 << 20;

/// One request and what came back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Probe {
    pub url: String,
    pub status: Option<u16>,
    /// 2xx/3xx, but the body is a Tomcat error page.
    pub tomcat_error: bool,
    pub error: Option<String>,
}

impl Probe {
    pub fn passes(&self) -> bool {
        self.status.is_some_and(|s| (200..400).contains(&s)) && !self.tomcat_error
    }

    pub fn describe(&self) -> String {
        match (self.status, &self.error) {
            (Some(s), _) if self.tomcat_error => format!("{s} with a Tomcat error page"),
            (Some(s), _) => s.to_string(),
            (None, Some(e)) => format!("no answer ({e})"),
            (None, None) => "no answer".into(),
        }
    }
}

/// What a Tomcat error page looks like in a body (a 5xx status is enough on
/// its own; this catches one served with a 200).
pub fn looks_like_tomcat_error(body: &str) -> bool {
    let title = regex::Regex::new(r"(?i)<title>\s*HTTP Status [45]\d\d").unwrap();
    title.is_match(body)
        || (body.contains("Apache Tomcat/")
            && (body.contains("Exception Report") || body.contains("Error report")))
}

/// The ports and shutdown command in a `server.xml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerPorts {
    /// `<Server port="8005" shutdown="SHUTDOWN">`.
    pub shutdown: Option<(u16, String)>,
    pub http: Vec<u16>,
    pub ajp: Vec<u16>,
}

pub fn read_ports(tomcat: &Path) -> Option<ServerPorts> {
    let text = std::fs::read_to_string(tomcat.join("conf").join("server.xml")).ok()?;
    Some(parse_ports(&text))
}

pub fn parse_ports(text: &str) -> ServerPorts {
    let (masked, _) = server_xml::mask_comments(text);
    let shutdown = server_xml::elements(&masked, "Server")
        .first()
        .and_then(|s| {
            let tag = s.tag(&masked);
            let port: u16 = server_xml::attr(tag, "port")?.parse().ok()?;
            let command = server_xml::attr(tag, "shutdown").unwrap_or_else(|| "SHUTDOWN".into());
            // A port of -1 turns the shutdown port off.
            Some((port, command))
        });
    let ajp = server_xml::elements(&masked, "Connector")
        .iter()
        .filter(|c| server_xml::is_ajp(c.tag(&masked)))
        .filter_map(|c| server_xml::attr(c.tag(&masked), "port")?.parse().ok())
        .collect();
    ServerPorts {
        shutdown,
        http: server_xml::http_ports(text),
        ajp,
    }
}

/// Tomcat's own pages: `/` on each HTTP port and each own web app on the first.
pub fn tomcat_urls(tomcat: &Path) -> Vec<String> {
    let Some(ports) = read_ports(tomcat) else {
        return Vec::new();
    };
    let mut urls: Vec<String> = ports
        .http
        .iter()
        .map(|p| format!("http://127.0.0.1:{p}/"))
        .collect();
    if let Some(first) = ports.http.first() {
        for app in super::inventory::own_webapps(tomcat) {
            let url = format!("http://127.0.0.1:{first}{}", context_path(&app));
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
    }
    urls
}

/// Apache's pages that proxy to Tomcat: `ProxyPass /path ajp://127.0.0.1:...`
/// (or `http://` to one of Tomcat's HTTP ports) in `httpd-ajp.conf` and the
/// other files `httpd.conf` includes. They're asked through Apache's own
/// port on this computer.
pub fn apache_proxied_urls(root: &Path, tomcat: &Path) -> Vec<String> {
    let http_ports = read_ports(tomcat).map(|p| p.http).unwrap_or_default();
    let re = regex::Regex::new(
        r"(?im)^[ \t]*ProxyPass[ \t]+(/\S*)[ \t]+(ajp|http)://(?:127\.0\.0\.1|localhost|\[::1\]):(\d+)",
    )
    .unwrap();
    let mut files = crate::health::apache_config_files_to_scan(root);
    let ajp_conf = root
        .join("apache")
        .join("conf")
        .join("extra")
        .join("httpd-ajp.conf");
    if ajp_conf.is_file() && !files.contains(&ajp_conf) {
        files.push(ajp_conf);
    }
    let apache_port = apache_port(root);
    let base = match apache_port {
        80 => "http://127.0.0.1".to_owned(),
        p => format!("http://127.0.0.1:{p}"),
    };
    let mut urls: Vec<String> = Vec::new();
    for file in files {
        if std::fs::metadata(&file).is_ok_and(|m| m.len() > MAX_CONFIG_BYTES) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for c in re.captures_iter(&text) {
            let port: u16 = c[3].parse().unwrap_or(0);
            if &c[2] == "http" && !http_ports.contains(&port) {
                continue;
            }
            let mut path = c[1].to_owned();
            if !path.ends_with('/') {
                path.push('/');
            }
            let url = format!("{base}{path}");
            if !urls.contains(&url) {
                urls.push(url);
            }
            if urls.len() >= MAX_PROXIED {
                return urls;
            }
        }
    }
    urls
}

fn apache_port(root: &Path) -> u16 {
    let listens = crate::production_endpoints::parse_apache_listen_endpoints(root);
    listens
        .iter()
        .find(|e| e.port == 80)
        .map(|e| e.port)
        .or_else(|| listens.first().map(|e| e.port))
        .unwrap_or(80)
}

/// Every page the switch compares.
pub fn urls(root: &Path) -> Vec<String> {
    let tomcat = root.join("tomcat");
    let mut urls = tomcat_urls(&tomcat);
    for u in apache_proxied_urls(root, &tomcat) {
        if !urls.contains(&u) {
            urls.push(u);
        }
    }
    urls
}

pub fn take(env: &dyn Env, urls: &[String]) -> Vec<Probe> {
    urls.iter()
        .map(|url| {
            let a = env.http_get(url);
            Probe {
                url: url.clone(),
                status: a.status,
                tomcat_error: a.tomcat_error,
                error: a.error,
            }
        })
        .collect()
}

pub fn passing_count(probes: &[Probe]) -> usize {
    probes.iter().filter(|p| p.passes()).count()
}

/// Pages that passed before and don't now. Pages that failed before aren't
/// compared; a page missing from `after` counts as failing.
pub fn regressions(before: &[Probe], after: &[Probe]) -> Vec<String> {
    before
        .iter()
        .filter(|b| b.passes())
        .filter_map(|b| match after.iter().find(|a| a.url == b.url) {
            Some(a) if a.passes() => None,
            Some(a) => Some(format!(
                "{} answered {} before and {} now",
                b.url,
                b.describe(),
                a.describe()
            )),
            None => Some(format!("{} wasn't checked after the update", b.url)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: &str = r#"<?xml version="1.0"?>
<Server port="8005" shutdown="STOP-ME">
  <!-- <Connector port="9999" protocol="HTTP/1.1"/> -->
  <Service name="Catalina">
    <Connector port="8080" protocol="HTTP/1.1" connectionTimeout="20000" redirectPort="8443" />
    <Connector port="8009" protocol="AJP/1.3" redirectPort="8443" secret="x" />
  </Service>
</Server>"#;

    #[test]
    fn ports_and_shutdown_command_come_from_server_xml() {
        let p = parse_ports(SERVER);
        assert_eq!(p.shutdown, Some((8005, "STOP-ME".to_owned())));
        assert_eq!(p.http, vec![8080]);
        assert_eq!(p.ajp, vec![8009]);
    }

    #[test]
    fn tomcat_error_pages_are_recognised() {
        assert!(looks_like_tomcat_error(
            "<html><head><title>HTTP Status 500 – Internal Server Error</title>"
        ));
        assert!(looks_like_tomcat_error(
            "<h3>Apache Tomcat/9.0.124</h3> Exception Report"
        ));
        assert!(!looks_like_tomcat_error(
            "<h1>It works!</h1> Apache Tomcat/9.0.124"
        ));
    }

    fn probe(url: &str, status: Option<u16>) -> Probe {
        Probe {
            url: url.into(),
            status,
            tomcat_error: false,
            error: None,
        }
    }

    #[test]
    fn a_page_that_passed_before_and_fails_now_is_a_regression_only() {
        let before = vec![
            probe("a", Some(200)),
            probe("b", Some(302)),
            probe("c", Some(404)),
            probe("d", Some(200)),
        ];
        let after = vec![
            probe("a", Some(200)),
            probe("b", Some(503)),
            probe("c", None),
            probe("d", Some(200)),
        ];
        let r = regressions(&before, &after);
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].contains("b answered 302 before and 503 now"));
        let mut error_page = probe("d", Some(200));
        error_page.tomcat_error = true;
        let r = regressions(&before, &[error_page]);
        assert!(r
            .iter()
            .any(|m| m.contains("d answered 200 before and 200 with a Tomcat error page")));
        assert!(r.iter().any(|m| m.contains("wasn't checked after")));
    }

    #[test]
    fn apache_paths_that_proxy_to_tomcat_are_found() {
        let root = std::env::temp_dir().join(format!("xampp-watch-{:016x}", rand::random::<u64>()));
        let conf = root.join("apache").join("conf");
        std::fs::create_dir_all(conf.join("extra")).unwrap();
        std::fs::create_dir_all(root.join("tomcat").join("conf")).unwrap();
        std::fs::write(root.join("tomcat/conf/server.xml"), SERVER).unwrap();
        std::fs::write(
            conf.join("httpd.conf"),
            "Listen 8088\nInclude \"conf/extra/httpd-ajp.conf\"\n",
        )
        .unwrap();
        std::fs::write(
            conf.join("extra/httpd-ajp.conf"),
            "#ProxyPass /off ajp://127.0.0.1:8009/off\n\
             ProxyPass /examples ajp://127.0.0.1:8009/examples smax=0 ttl=60 retry=5\n\
             ProxyPassReverse /examples ajp://127.0.0.1:8009/examples\n\
             ProxyPass /web http://127.0.0.1:8080/web\n\
             ProxyPass /other http://127.0.0.1:9090/other\n\
             ProxyPass /examples ajp://127.0.0.1:8009/examples\n",
        )
        .unwrap();
        let urls = apache_proxied_urls(&root, &root.join("tomcat"));
        assert_eq!(
            urls,
            vec![
                "http://127.0.0.1:8088/examples/".to_owned(),
                "http://127.0.0.1:8088/web/".to_owned()
            ]
        );
        let all = urls_for_test(&root);
        assert!(all.contains(&"http://127.0.0.1:8080/".to_owned()));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn urls_for_test(root: &Path) -> Vec<String> {
        urls(root)
    }
}
