//! Reading and changing Apache's SSL settings (plan §4). Only the
//! certificate lines of HTTPS virtual hosts whose names the certificate
//! covers are changed; each changed line is kept, commented out, right
//! above its replacement, so removing puts back exactly what was there even
//! if the rest of the file has been edited since.

use serde::Serialize;

/// Comment written above a line this tool changed or added.
pub const WAS_MARKER: &str = "# xampp-toolbox-https was: ";
pub const ADDED_MARKER: &str = "# xampp-toolbox-https added";

/// The config files with HTTPS virtual hosts, relative to `apache\conf`.
pub const SSL_CONFIGS: &[&str] = &["extra/httpd-ssl.conf", "extra/httpd-vhosts.conf"];

#[derive(Debug, Clone, Serialize)]
pub struct Vhost {
    /// Relative to `apache\conf`, e.g. `extra/httpd-ssl.conf`.
    pub file: String,
    /// 1-based line of `<VirtualHost ...>`.
    pub line: usize,
    pub address: String,
    pub server_name: Option<String>,
    pub aliases: Vec<String>,
    /// `SSLEngine on`.
    pub ssl: bool,
    /// As written in the config.
    pub certificate: Option<String>,
    pub key: Option<String>,
}

impl Vhost {
    /// Its host names, lower case, without ports, leaving out the
    /// `example.com` placeholders XAMPP's own files use.
    pub fn names(&self) -> Vec<String> {
        self.server_name
            .iter()
            .chain(self.aliases.iter())
            .map(|n| host_only(n))
            .filter(|n| !n.is_empty() && !is_placeholder(n))
            .collect()
    }
}

fn host_only(name: &str) -> String {
    let n = name.trim().trim_matches('"').to_ascii_lowercase();
    let n = n
        .strip_prefix("https://")
        .or_else(|| n.strip_prefix("http://"))
        .unwrap_or(&n)
        .to_string();
    // `name:port`, but not an IPv6 address.
    match n.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.chars().all(|c| c.is_ascii_digit()) => {
            host.to_string()
        }
        _ => n,
    }
}

/// XAMPP's stock `httpd-ssl.conf` says `ServerName www.example.com:443`.
pub(crate) fn is_placeholder(name: &str) -> bool {
    ["example.com", "example.org", "example.net"]
        .iter()
        .any(|p| name == *p || name.ends_with(&format!(".{p}")))
}

/// Whether a certificate can carry the name. Browsers (and rustls) refuse a
/// wildcard directly under a one-word name, such as `*.localhost` or
/// `*.test`; `*.site.test` is fine.
pub fn is_certifiable(name: &str) -> bool {
    name.strip_prefix("*.")
        .is_none_or(|parent| parent.contains('.'))
}

/// The suffixes that only ever mean this computer or a private network.
pub const LOCAL_SUFFIXES: [&str; 7] = [
    "localhost",
    "test",
    "local",
    "lan",
    "internal",
    "home.arpa",
    "invalid",
];

/// Names that can only mean this computer or a private network, so a
/// locally trusted certificate for them can't stand in for a real site:
/// a loopback address, or a name that is (or ends in) a local suffix. Not
/// any other one-word name: in a certificate authority's name limits a
/// name stands for every name under it, so `nas` (or `com`) would let the
/// authority sign for a whole top-level domain, which may be a public one.
pub fn is_local_name(name: &str) -> bool {
    if name
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
    {
        return true;
    }
    let host = name.strip_prefix("*.").unwrap_or(name);
    LOCAL_SUFFIXES
        .iter()
        .any(|tld| host == *tld || host.ends_with(&format!(".{tld}")))
}

fn unquote(value: &str) -> String {
    value.trim().trim_matches('"').to_string()
}

/// The virtual hosts in one config file.
pub fn vhosts(file: &str, text: &str) -> Vec<Vhost> {
    let mut out = Vec::new();
    let mut current: Option<Vhost> = None;
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("<virtualhost") {
            current = Some(Vhost {
                file: file.to_string(),
                line: i + 1,
                address: line[12..].trim_end_matches('>').trim().to_string(),
                server_name: None,
                aliases: Vec::new(),
                ssl: false,
                certificate: None,
                key: None,
            });
            continue;
        }
        if lower.starts_with("</virtualhost") {
            out.extend(current.take());
            continue;
        }
        let Some(v) = current.as_mut() else { continue };
        let mut words = line.split_whitespace();
        let directive = words.next().unwrap_or_default().to_ascii_lowercase();
        let rest = line[directive.len()..].trim();
        match directive.as_str() {
            "servername" => v.server_name = rest.split_whitespace().next().map(unquote),
            "serveralias" => v.aliases.extend(rest.split_whitespace().map(unquote)),
            "sslengine" => v.ssl = rest.eq_ignore_ascii_case("on"),
            "sslcertificatefile" => v.certificate = Some(unquote(rest)),
            "sslcertificatekeyfile" => v.key = Some(unquote(rest)),
            _ => {}
        }
    }
    out
}

/// Whether the certificate's `chosen` names cover `name` (a `*.` wildcard
/// covers one label).
pub fn covers(chosen: &[String], name: &str) -> bool {
    chosen.iter().any(|c| {
        c.eq_ignore_ascii_case(name)
            || c.strip_prefix("*.").is_some_and(|parent| {
                name.strip_suffix(parent)
                    .and_then(|label| label.strip_suffix('.'))
                    .is_some_and(|label| !label.is_empty() && !label.contains('.') && label != "*")
            })
    })
}

/// An HTTPS virtual host gets the certificate when every name it answers to
/// is covered; one with no name is XAMPP's default (`localhost`). A
/// wildcard no certificate can carry (`ServerAlias *.localhost`) doesn't
/// stop it: no certificate covers those names now either.
pub fn should_change(v: &Vhost, chosen: &[String]) -> bool {
    let names: Vec<String> = v
        .names()
        .into_iter()
        .filter(|n| is_certifiable(n))
        .collect();
    v.ssl
        && names.iter().all(|n| covers(chosen, n))
        && (!names.is_empty() || covers(chosen, "localhost"))
}

fn same_path(a: &str, b: &str) -> bool {
    let norm = |p: &str| unquote(p).replace('\\', "/").to_ascii_lowercase();
    norm(a) == norm(b)
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// Points the virtual hosts starting at `starts` (1-based lines) at `crt`
/// and `key`. Chain files are commented out (the certificate is signed
/// directly by the trusted local authority). Lines already pointing at
/// `crt`/`key` are left as they are, so running it again changes nothing.
pub fn point_at(text: &str, starts: &[usize], crt: &str, key: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    let mut has_crt = false;
    let mut has_key = false;
    let mut engine_indent = String::from("    ");
    for (i, (raw, eol)) in split_lines(text).into_iter().enumerate() {
        // Lines this adds end like the line they go with (a file can mix
        // CRLF and LF); the original lines keep their own endings.
        let new_eol = if eol.is_empty() {
            default_eol(text)
        } else {
            eol
        };
        let line = raw.trim();
        let lower = line.to_ascii_lowercase();
        let active = !line.starts_with('#');
        if active && lower.starts_with("<virtualhost") {
            inside = starts.contains(&(i + 1));
            has_crt = false;
            has_key = false;
        }
        if inside && active && lower.starts_with("</virtualhost") {
            // Hosts that relied on the server-wide certificate get their own.
            for (missing, directive, path) in [
                (!has_crt, "SSLCertificateFile", crt),
                (!has_key, "SSLCertificateKeyFile", key),
            ] {
                if missing {
                    out.push_str(&format!(
                        "{engine_indent}{ADDED_MARKER}{new_eol}{engine_indent}{directive} \"{path}\"{new_eol}"
                    ));
                }
            }
            inside = false;
        }
        let directive = lower.split_whitespace().next().unwrap_or_default();
        let target = match directive {
            "sslcertificatefile" => Some(Some(("SSLCertificateFile", crt))),
            "sslcertificatekeyfile" => Some(Some(("SSLCertificateKeyFile", key))),
            "sslcertificatechainfile" => Some(None),
            _ => None,
        };
        if inside && active && directive == "sslengine" {
            engine_indent = indent_of(raw).to_string();
        }
        let indent = indent_of(raw);
        let kept = raw.trim_start();
        match target.filter(|_| inside && active) {
            Some(Some((name, path))) => {
                if directive == "sslcertificatefile" {
                    has_crt = true;
                } else {
                    has_key = true;
                }
                if same_path(line[directive.len()..].trim(), path) {
                    out.push_str(raw);
                } else {
                    out.push_str(&format!(
                        "{indent}{WAS_MARKER}{kept}{new_eol}{indent}{name} \"{path}\""
                    ));
                }
            }
            Some(None) => out.push_str(&format!("{indent}{WAS_MARKER}{kept}")),
            None => out.push_str(raw),
        }
        out.push_str(eol);
    }
    out
}

/// Each line without its ending, and the ending (`\r\n`, `\n`, or `""` for
/// a last line without one).
fn split_lines(text: &str) -> Vec<(&str, &str)> {
    text.split_inclusive('\n')
        .map(|l| match l.strip_suffix("\r\n") {
            Some(content) => (content, "\r\n"),
            None => match l.strip_suffix('\n') {
                Some(content) => (content, "\n"),
                None => (l, ""),
            },
        })
        .collect()
}

fn default_eol(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

/// Undoes `point_at`: each `was:` line becomes active again and the line
/// this tool put after it is removed; added lines are removed. Returns the
/// text and how many lines were restored or removed.
pub fn restore(text: &str, crt: &str, key: &str) -> (String, usize) {
    let lines = split_lines(text);
    let ours = |l: &str| {
        let t = l.trim();
        let directive = t
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let value = t[directive.len().min(t.len())..].trim();
        (directive == "sslcertificatefile" && same_path(value, crt))
            || (directive == "sslcertificatekeyfile" && same_path(value, key))
    };
    let mut out = String::new();
    let mut changes = 0;
    let mut i = 0;
    while i < lines.len() {
        let (raw, eol) = lines[i];
        let t = raw.trim_start();
        let ours_next = lines.get(i + 1).is_some_and(|(next, _)| ours(next));
        if let Some(original) = t.strip_prefix(WAS_MARKER) {
            // The replacement line's ending is the original line's.
            let ending = if ours_next { lines[i + 1].1 } else { eol };
            out.push_str(&format!("{}{original}{ending}", indent_of(raw)));
            changes += 1;
            if ours_next {
                i += 1;
            }
        } else if t.starts_with(ADDED_MARKER) {
            changes += 1;
            if ours_next {
                i += 1;
            }
        } else {
            out.push_str(raw);
            out.push_str(eol);
        }
        i += 1;
    }
    (out, changes)
}

/// A virtual host as `httpd -S` names it: its file (forward slashes, lower
/// case) and the line of its `<VirtualHost>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VhostLoc {
    pub file: String,
    pub line: usize,
}

impl VhostLoc {
    pub fn new(file: &str, line: usize) -> Self {
        VhostLoc {
            file: file.replace('\\', "/").to_ascii_lowercase(),
            line,
        }
    }
}

impl std::fmt::Display for VhostLoc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.file.rsplit('/').next().unwrap_or(&self.file);
        write!(f, "{name}:{}", self.line)
    }
}

/// Which virtual host answers on one address and port (`httpd -S`).
#[derive(Debug, Clone)]
pub struct PortRoutes {
    pub port: u16,
    pub default: Option<VhostLoc>,
    /// `ServerName`s and aliases (lower case) and where they go.
    pub names: Vec<(String, VhostLoc)>,
}

/// `name (file:line)` → the location.
fn loc_of(text: &str) -> Option<VhostLoc> {
    let inner = text.rsplit_once('(')?.1.strip_suffix(')')?;
    let (file, line) = inner.rsplit_once(':')?;
    Some(VhostLoc::new(file, line.parse().ok()?))
}

/// Reads `httpd -S`'s "VirtualHost configuration" section.
pub fn parse_vhost_map(text: &str) -> Vec<PortRoutes> {
    let mut out: Vec<PortRoutes> = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        let t = line.trim();
        if !indented {
            let Some((addr, rest)) = t.split_once(char::is_whitespace) else {
                continue;
            };
            let Some(port) = addr.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) else {
                continue;
            };
            let rest = rest.trim();
            if rest.starts_with("is a NameVirtualHost") {
                out.push(PortRoutes {
                    port,
                    default: None,
                    names: Vec::new(),
                });
            } else if let Some(loc) = loc_of(rest) {
                // One host on this address: it answers every name.
                let name = rest
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                out.push(PortRoutes {
                    port,
                    default: Some(loc.clone()),
                    names: vec![(name, loc)],
                });
            }
            continue;
        }
        let Some(routes) = out.last_mut() else {
            continue;
        };
        if let Some(rest) = t.strip_prefix("default server ") {
            routes.default = loc_of(rest);
        } else if let Some(rest) = t.strip_prefix(&format!("port {} namevhost ", routes.port)) {
            if let Some(loc) = loc_of(rest) {
                let name = rest
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                routes.names.push((name, loc));
            }
        } else if let Some(alias) = t.strip_prefix("alias ") {
            if let Some(loc) = routes.names.last().map(|(_, l)| l.clone()) {
                routes.names.push((alias.trim().to_ascii_lowercase(), loc));
            }
        }
    }
    out
}

/// The virtual host Apache picks for `name` on `port`: the one named (or
/// aliased) so, else that port's default.
pub fn route(routes: &[PortRoutes], port: u16, name: &str) -> Option<VhostLoc> {
    let on_port: Vec<&PortRoutes> = routes.iter().filter(|r| r.port == port).collect();
    for r in &on_port {
        if let Some((_, loc)) = r
            .names
            .iter()
            .find(|(n, _)| covers(std::slice::from_ref(n), name))
        {
            return Some(loc.clone());
        }
    }
    on_port.iter().find_map(|r| r.default.clone())
}

/// The HTTPS port from `httpd-ssl.conf`'s first active `Listen`.
pub fn https_port(ssl_conf: &str) -> Option<u16> {
    ssl_conf
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .find_map(|l| {
            let mut words = l.split_whitespace();
            if !words.next()?.eq_ignore_ascii_case("listen") {
                return None;
            }
            words.next()?.rsplit(':').next()?.parse().ok()
        })
}

/// Whether `httpd.conf` loads mod_ssl and includes `httpd-ssl.conf`.
pub fn ssl_enabled(httpd_conf: &str) -> (bool, bool) {
    let active = || {
        httpd_conf
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with('#'))
            .map(str::to_ascii_lowercase)
    };
    let module = active().any(|l| l.starts_with("loadmodule") && l.contains("ssl_module"));
    let include = active().any(|l| l.starts_with("include") && l.contains("httpd-ssl.conf"));
    (module, include)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SSL_CONF: &str = "Listen 443\n\
        <VirtualHost _default_:443>\n\
        DocumentRoot \"C:/xampp/htdocs\"\n\
        ServerName www.example.com:443\n\
        SSLEngine on\n\
        SSLCertificateFile \"conf/ssl.crt/server.crt\"\n\
        #SSLCertificateFile \"conf/ssl.crt/server-dsa.crt\"\n\
        SSLCertificateKeyFile \"conf/ssl.key/server.key\"\n\
        #SSLCertificateChainFile \"conf/ssl.crt/server-ca.crt\"\n\
        </VirtualHost>\n\
        <VirtualHost *:443>\n\
            ServerName localhost\n\
            ServerAlias *.localhost\n\
            SSLEngine on\n\
            SSLCertificateFile \"D:/xampp/apache/ssl/localhost/server.crt\"\n\
            SSLCertificateKeyFile \"D:/xampp/apache/ssl/localhost/server.key\"\n\
            SSLCertificateChainFile \"D:/xampp/apache/ssl/localhost/chain.crt\"\n\
        </VirtualHost>\n\
        <VirtualHost *:443>\n\
            ServerName shop.com.au\n\
            SSLEngine on\n\
            SSLCertificateFile \"C:/certs/shop.crt\"\n\
        </VirtualHost>\n";

    fn chosen() -> Vec<String> {
        ["localhost", "*.localhost", "127.0.0.1"]
            .into_iter()
            .map(String::from)
            .collect()
    }

    #[test]
    fn reads_virtual_hosts() {
        let v = vhosts("extra/httpd-ssl.conf", SSL_CONF);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].line, 2);
        assert_eq!(v[0].address, "_default_:443");
        assert!(
            v[0].names().is_empty(),
            "the example.com placeholder doesn't count"
        );
        assert_eq!(v[0].certificate.as_deref(), Some("conf/ssl.crt/server.crt"));
        assert_eq!(v[1].names(), ["localhost", "*.localhost"]);
        assert!(v.iter().all(|h| h.ssl));
    }

    #[test]
    fn changes_only_hosts_the_certificate_covers() {
        let v = vhosts("extra/httpd-ssl.conf", SSL_CONF);
        assert!(should_change(&v[0], &chosen()), "default host is localhost");
        assert!(should_change(&v[1], &chosen()));
        assert!(
            !should_change(&v[2], &chosen()),
            "a real site's certificate is left alone"
        );
        assert!(
            should_change(&v[1], &["localhost".to_string()]),
            "ServerAlias *.localhost can't be certified, so it doesn't block"
        );
        assert!(
            !should_change(&v[1], &["127.0.0.1".to_string()]),
            "localhost not chosen"
        );
    }

    #[test]
    fn wildcards_under_one_word_names_cant_be_certified() {
        assert!(!is_certifiable("*.localhost"));
        assert!(!is_certifiable("*.test"));
        assert!(is_certifiable("*.site.test"));
        assert!(is_certifiable("localhost"));
        assert!(is_certifiable("::1"));
    }

    #[test]
    fn wildcards_cover_one_label() {
        let c = vec!["*.localhost".to_string(), "site.test".to_string()];
        assert!(covers(&c, "a.localhost"));
        assert!(covers(&c, "*.localhost"));
        assert!(!covers(&c, "a.b.localhost"));
        assert!(!covers(&c, "localhost"));
        assert!(covers(&c, "SITE.test"));
        assert!(!covers(&c, "evilsite.test"));
    }

    #[test]
    fn point_at_then_restore_gives_back_the_original() {
        let crt = "C:/xampp/apache/conf/xampp-toolbox-https/server.crt";
        let key = "C:/xampp/apache/conf/xampp-toolbox-https/server.key";
        let changed = point_at(SSL_CONF, &[2, 11], crt, key);
        let v = vhosts("x", &changed);
        assert_eq!(v[0].certificate.as_deref(), Some(crt));
        assert_eq!(v[0].key.as_deref(), Some(key));
        assert_eq!(v[1].certificate.as_deref(), Some(crt));
        assert_eq!(
            v[2].certificate.as_deref(),
            Some("C:/certs/shop.crt"),
            "not chosen, not changed"
        );
        assert!(changed.contains("# xampp-toolbox-https was: SSLCertificateChainFile"));
        assert!(!changed
            .lines()
            .any(|l| l.trim_start().starts_with("SSLCertificateChainFile")));
        let indented = point_at(
            "<VirtualHost *:443>\n    SSLEngine on\n    SSLCertificateFile x\n</VirtualHost>\n",
            &[1],
            crt,
            key,
        );
        assert!(
            indented.contains(&format!("    # xampp-toolbox-https was: SSLCertificateFile x\n    SSLCertificateFile \"{crt}\"\n")),
            "keeps indentation: {indented}"
        );
        // The second host now starts 2 lines later (two `was:` lines above it).
        assert_eq!(vhosts("x", &changed)[1].line, 13);
        assert_eq!(
            point_at(&changed, &[2, 13], crt, key),
            changed,
            "running again changes nothing"
        );

        let (restored, n) = restore(&changed, crt, key);
        assert_eq!(restored, SSL_CONF);
        assert_eq!(n, 5);
        assert_eq!(restore(SSL_CONF, crt, key).1, 0);

        let crlf = SSL_CONF.replace('\n', "\r\n");
        let changed = point_at(&crlf, &[2, 11], crt, key);
        assert!(
            !changed.replace("\r\n", "").contains('\n'),
            "keeps CRLF line endings"
        );
        assert_eq!(restore(&changed, crt, key).0, crlf, "back byte for byte");
        // XAMPP's lines with LF, a hand-added host with CRLF.
        let mixed = format!(
            "{SSL_CONF}<VirtualHost *:443>\r\n  ServerName site.test\r\n  SSLEngine on\r\n  \
             SSLCertificateFile \"x.crt\"  \r\n</VirtualHost>\r\n"
        );
        let site = vhosts("x", &mixed)
            .iter()
            .find(|v| v.server_name.as_deref() == Some("site.test"))
            .unwrap()
            .line;
        let changed = point_at(&mixed, &[2, site], crt, key);
        assert!(
            changed.contains(&format!("  SSLCertificateFile \"{crt}\"\r\n")),
            "new line ends like its neighbours"
        );
        assert_eq!(
            restore(&changed, crt, key).0,
            mixed,
            "mixed endings and trailing spaces come back"
        );
        let no_final_newline = SSL_CONF.trim_end();
        assert_eq!(
            restore(&point_at(no_final_newline, &[2], crt, key), crt, key).0,
            no_final_newline
        );
    }

    #[test]
    fn hosts_without_their_own_certificate_get_one_and_lose_it_again() {
        let text = "<VirtualHost *:443>\n  ServerName localhost\n  SSLEngine on\n</VirtualHost>\n";
        let changed = point_at(text, &[1], "a.crt", "a.key");
        assert_eq!(
            changed,
            "<VirtualHost *:443>\n  ServerName localhost\n  SSLEngine on\n  # xampp-toolbox-https added\n  \
             SSLCertificateFile \"a.crt\"\n  # xampp-toolbox-https added\n  SSLCertificateKeyFile \"a.key\"\n</VirtualHost>\n"
        );
        assert_eq!(restore(&changed, "a.crt", "a.key").0, text);
    }

    #[test]
    fn reads_the_port_and_whether_ssl_is_on() {
        assert_eq!(https_port(SSL_CONF), Some(443));
        assert_eq!(
            https_port("#Listen 1\nListen 127.0.0.1:8443 https\n"),
            Some(8443)
        );
        assert_eq!(https_port("nothing"), None);
        assert_eq!(
            ssl_enabled(
                "LoadModule ssl_module modules/mod_ssl.so\nInclude conf/extra/httpd-ssl.conf\n"
            ),
            (true, true)
        );
        assert_eq!(
            ssl_enabled("#LoadModule ssl_module x\n# Include conf/extra/httpd-ssl.conf\n"),
            (false, false)
        );
    }

    #[test]
    fn reads_httpd_s_and_routes_names() {
        let map = "VirtualHost configuration:\n\
            *:8443                 is a NameVirtualHost\n\
            \x20        default server mysite.test (C:/x/conf/extra/httpd-vhosts.conf:47)\n\
            \x20        port 8443 namevhost mysite.test (C:/x/conf/extra/httpd-vhosts.conf:47)\n\
            \x20        port 8443 namevhost localhost (C:/x/conf/extra/httpd-ssl.conf:130)\n\
            \x20                alias *.localhost\n\
            \x20        port 8443 namevhost www.example.com (C:/X/conf/extra/httpd-ssl.conf:122)\n\
            *:8183                 localhost (C:/x/conf/extra/xampp-toolbox-sites.conf:5)\n\
            ServerRoot: \"C:/x\"\n";
        let routes = parse_vhost_map(map);
        assert_eq!(routes.len(), 2);
        let ssl = |line| VhostLoc::new("c:/x/conf/extra/httpd-ssl.conf", line);
        assert_eq!(route(&routes, 8443, "localhost"), Some(ssl(130)));
        assert_eq!(
            route(&routes, 8443, "blog.localhost"),
            Some(ssl(130)),
            "through the alias"
        );
        assert_eq!(
            route(&routes, 8443, "unknown.test"),
            Some(VhostLoc::new("C:/x/conf/extra/httpd-vhosts.conf", 47))
        );
        assert_eq!(
            route(&routes, 8443, "www.example.com"),
            Some(ssl(122)),
            "case-insensitive file"
        );
        assert_eq!(route(&routes, 8183, "anything").unwrap().line, 5);
        assert_eq!(route(&routes, 9999, "localhost"), None);
        assert_eq!(ssl(130).to_string(), "httpd-ssl.conf:130");
    }

    #[test]
    fn local_names() {
        for n in [
            "localhost",
            "*.localhost",
            "a.localhost",
            "site.test",
            "nas.lan",
            "lan",
            "127.0.0.1",
            "::1",
        ] {
            assert!(is_local_name(n), "{n}");
        }
        // One-word names stand for a whole top-level domain in name limits.
        for n in [
            "shop.com.au",
            "example.dev",
            "8.8.8.8",
            "site.app",
            "box",
            "com",
            "",
            "*.com",
            "notlocalhost",
        ] {
            assert!(!is_local_name(n), "{n}");
        }
        assert_eq!(host_only("Site.Test:8443"), "site.test");
        assert_eq!(host_only("::1"), "::1");
    }
}
