//! Where production Apache and MariaDB actually listen, parsed from config.

use regex::Regex;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Endpoint {
    pub host: IpAddr,
    pub port: u16,
}

impl Endpoint {
    pub fn loopback(port: u16) -> Self {
        Self {
            host: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
        }
    }

    pub fn socket_addr(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.port)
    }

    /// Addresses to probe when deciding if production is listening.
    pub fn probe_addrs(&self) -> Vec<SocketAddr> {
        if self.host.is_unspecified() {
            vec![
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port),
                SocketAddr::new(IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)), self.port),
            ]
        } else {
            vec![self.socket_addr()]
        }
    }
}

/// True if nothing accepts TCP on any probe address for this endpoint.
pub fn is_endpoint_free(ep: &Endpoint) -> bool {
    ep.probe_addrs().iter().all(|addr| TcpListener::bind(addr).is_ok())
}

/// True if at least one probe address is in use.
pub fn is_endpoint_in_use(ep: &Endpoint) -> bool {
    !is_endpoint_free(ep)
}

pub fn parse_apache_listen_endpoints(production_root: &Path) -> Vec<Endpoint> {
    let conf = production_root.join("apache\\conf\\httpd.conf");
    let text = std::fs::read_to_string(&conf).unwrap_or_default();
    let re = Regex::new(r"(?m)^[ \t]*Listen[ \t]+(?:(\S+):)?(\d+)").unwrap();
    let mut out = Vec::new();
    for cap in re.captures_iter(&text) {
        let port = cap[2].parse().unwrap_or(80);
        let host = parse_listen_host(cap.get(1).map(|m| m.as_str()));
        push_endpoint(&mut out, Endpoint { host, port });
    }
    if out.is_empty() {
        out.push(Endpoint::loopback(80));
    }
    out
}

pub fn parse_mariadb_endpoint(production_root: &Path) -> Endpoint {
    let ini = production_root.join("mysql\\bin\\my.ini");
    let text = std::fs::read_to_string(&ini).unwrap_or_default();
    let port = server_setting(&text, "port")
        .and_then(|s| s.parse().ok())
        .unwrap_or(3306);
    let bind = server_setting(&text, "bind-address");
    let host = match bind.as_deref() {
        Some("0.0.0.0") | Some("*") | None => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        Some(s) => parse_listen_host(Some(s)),
    };
    Endpoint { host, port }
}

fn server_setting(text: &str, key: &str) -> Option<String> {
    let mut server = false;
    let mut found = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            server = matches!(line.trim_matches(['[', ']']).to_ascii_lowercase().as_str(), "mysqld" | "server" | "mariadb" | "mariadbd");
        } else if server {
            if let Some((k, value)) = line.split_once('=') {
                if k.trim().eq_ignore_ascii_case(key) {
                    found = Some(value.split(['#', ';']).next().unwrap_or("").trim().trim_matches(['\'', '"']).to_owned());
                }
            }
        }
    }
    found
}

pub fn configure_client(command: &mut std::process::Command, root: &Path, password: Option<&str>) -> crate::Result<()> {
    let text = std::fs::read_to_string(root.join("mysql\\bin\\my.ini")).unwrap_or_default();
    if text.lines().any(|l| l.trim_start().starts_with("!include")) {
        return Err(crate::MigrateError::GateBlocked("MariaDB config includes require explicit endpoint review before automatic export".into()));
    }
    if text.lines().any(|line| {
        let group = line.trim().to_ascii_lowercase();
        ["[mysqld-", "[server-", "[mariadb-", "[mariadbd-"].iter().any(|prefix| group.starts_with(prefix))
    }) {
        return Err(crate::MigrateError::GateBlocked("version-specific database server groups require explicit endpoint review before export".into()));
    }
    if let Some(port) = server_setting(&text, "port") {
        if port.parse::<u16>().ok().filter(|port| *port > 0).is_none() {
            return Err(crate::MigrateError::GateBlocked("invalid production database port".into()));
        }
    }
    if let Some(bind) = server_setting(&text, "bind-address") {
        if bind != "*" && bind.parse::<IpAddr>().is_err() {
            return Err(crate::MigrateError::GateBlocked("hostname/multiple database bind addresses require explicit endpoint review".into()));
        }
    }
    let endpoint = parse_mariadb_endpoint(root);
    let host = if endpoint.host.is_unspecified() {
        if endpoint.host.is_ipv6() { "::1".into() } else { "127.0.0.1".into() }
    } else { endpoint.host.to_string() };
    command.args(["--no-defaults", "--protocol=tcp", &format!("--host={host}"), &format!("--port={}", endpoint.port), "--user=root"]);
    command.env_remove("MYSQL_PWD");
    if let Some(password) = password { command.env("MYSQL_PWD", password); }
    Ok(())
}

fn parse_listen_host(raw: Option<&str>) -> IpAddr {
    match raw {
        None | Some("*") => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        Some(s) => s
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
    }
}

fn push_endpoint(out: &mut Vec<Endpoint>, ep: Endpoint) {
    if !out.contains(&ep) {
        out.push(ep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, rel: &str, text: &str) {
        let path = p.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn parses_listen_and_mariadb_bind() {
        let root = std::env::temp_dir().join(format!(
            "xampp-migrate-endpoints-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write(
            &root,
            "apache\\conf\\httpd.conf",
            "# comment\r\nListen 127.0.0.1:8080\r\nListen 443\r\n",
        );
        write(
            &root,
            "mysql\\bin\\my.ini",
            "[mysqld]\r\nport=3307\r\nbind-address=127.0.0.1\r\n",
        );
        let apache = parse_apache_listen_endpoints(&root);
        assert!(apache.iter().any(|e| e.port == 8080));
        assert!(apache.iter().any(|e| e.port == 443));
        let db = parse_mariadb_endpoint(&root);
        assert_eq!(db.port, 3307);
        assert_eq!(db.host, IpAddr::V4(Ipv4Addr::LOCALHOST));
        let _ = std::fs::remove_dir_all(&root);
    }
}
