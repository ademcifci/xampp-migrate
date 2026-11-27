//! Where production Apache and MariaDB actually listen, parsed from config.

use regex::Regex;
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};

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
    ep.probe_addrs()
        .iter()
        .all(|addr| TcpListener::bind(addr).is_ok())
}

/// True if at least one probe address is in use.
pub fn is_endpoint_in_use(ep: &Endpoint) -> bool {
    !is_endpoint_free(ep)
}

const MAX_INCLUDE_FILES: usize = 32;

pub fn parse_apache_listen_endpoints(production_root: &Path) -> Vec<Endpoint> {
    let apache_root = production_root.join("apache");
    let conf_dir = apache_root.join("conf");
    let main = conf_dir.join("httpd.conf");
    let text = std::fs::read_to_string(&main).unwrap_or_default();
    let re = listen_regex();
    let mut out = Vec::new();
    collect_listens_from_text(&text, &re, &mut out);
    let includes = direct_include_paths(&text, &apache_root);
    for inc in includes.into_iter().take(MAX_INCLUDE_FILES) {
        if let Ok(body) = std::fs::read_to_string(&inc) {
            collect_listens_from_text(&body, &re, &mut out);
        }
    }
    if out.is_empty() {
        out.push(Endpoint::loopback(80));
    }
    out
}

fn listen_regex() -> Regex {
    Regex::new(r"(?m)^[ \t]*Listen[ \t]+(?:(\S+):)?(\d+)").unwrap()
}

fn collect_listens_from_text(text: &str, re: &Regex, out: &mut Vec<Endpoint>) {
    for cap in re.captures_iter(text) {
        let port = cap[2].parse().unwrap_or(80);
        let host = parse_listen_host(cap.get(1).map(|m| m.as_str()));
        push_endpoint(out, Endpoint { host, port });
    }
}

/// One level of `Include` / `IncludeOptional` paths relative to the Apache root (`xampp/apache`).
fn direct_include_paths(httpd_conf_text: &str, apache_root: &Path) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in httpd_conf_text.lines() {
        let t = line.trim();
        let path_str = t
            .strip_prefix("IncludeOptional")
            .or_else(|| t.strip_prefix("Include"))
            .map(str::trim)
            // Stock XAMPP quotes some: `Include "conf/extra/httpd-xampp.conf"`.
            .map(|p| {
                p.strip_prefix('"')
                    .and_then(|p| p.strip_suffix('"'))
                    .unwrap_or(p)
            })
            .filter(|p| !p.is_empty());
        if let Some(path_str) = path_str {
            if path_str.contains('*') || path_str.contains('?') {
                continue;
            }
            let resolved = if Path::new(path_str).is_absolute() {
                PathBuf::from(path_str)
            } else {
                apache_root.join(path_str)
            };
            if seen.insert(resolved.clone()) {
                out.push(resolved);
            }
        }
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
    crate::mariadb_update::ini::server_option(text, key)
}

/// Short-lived `[client]` defaults file so the password is not passed via `MYSQL_PWD`.
pub struct MysqlClientDefaults {
    path: PathBuf,
}

impl MysqlClientDefaults {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Short-lived defaults file for any mysql client invocation (not only production export).
    pub fn write(password: &str) -> std::io::Result<Self> {
        Self::write_group("", "client", password)
    }

    /// `base` (such as a copy of my.ini) followed by `[group]` with the
    /// password, for tools that read a single `--defaults-file`. The file is
    /// in the user's temp folder, never the work folder, and is removed on drop.
    pub fn write_group(base: &str, group: &str, password: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "xampp-toolbox-mysql-{}-{:016x}.cnf",
            std::process::id(),
            rand::random::<u64>()
        ));
        if !crate::platform::fits_ansi_code_page(&path.to_string_lossy()) {
            return Err(std::io::Error::other(format!(
                "the temporary folder {} has characters the MariaDB tools can't read (outside this computer's ANSI code page), so the password can't be passed to them; nothing was run. \
                 Set the TEMP and TMP environment variables to a folder with a plain-ASCII path, then try again",
                std::env::temp_dir().display()
            )));
        }
        let separator = if base.is_empty() || base.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        let body = format!(
            "{base}{separator}[{group}]\npassword={}\n",
            quoted_option_value(password)
        );
        crate::safety_io::atomic_write_private(&path, body.as_bytes())?;
        Ok(Self { path })
    }
}

impl Drop for MysqlClientDefaults {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Removes the password files a crash left behind: those named for a process
/// that isn't running any more. Best effort.
pub fn sweep_stale_client_defaults() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(pid) = client_defaults_pid(&entry.file_name().to_string_lossy()) else {
            continue;
        };
        if pid != std::process::id() && !crate::cutover_wizard::lock::pid_is_running(pid) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The PID in `xampp-toolbox-mysql-<pid>-<random>.cnf`.
fn client_defaults_pid(name: &str) -> Option<u32> {
    let rest = name
        .strip_prefix("xampp-toolbox-mysql-")?
        .strip_suffix(".cnf")?;
    let (pid, random) = rest.split_once('-')?;
    (random.len() == 16 && random.bytes().all(|b| b.is_ascii_hexdigit())).then_some(())?;
    pid.parse().ok()
}

/// A double-quoted option file value. Unquoted, MariaDB ends a value at `#`
/// (a comment) and trims spaces around it; quoted, both are kept, and `\\`,
/// `\"`, `\n` and `\r` are read back as the characters they stand for.
fn quoted_option_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Password-only cnf; must be the first client option.
///
/// XAMPP `mysql.exe` / `mysqldump.exe` accept `--defaults-extra-file` for the
/// client. `--defaults-file` is for `mysqld.exe` only and yields "unknown option"
/// on the interactive client.
pub(crate) fn push_mysql_password_extra_file_first(
    command: &mut std::process::Command,
    path: &Path,
) {
    let path = path.display().to_string().replace('\\', "/");
    command.arg(format!("--defaults-extra-file={path}"));
}

/// Redacted command line for operator-facing errors (password file paths hidden).
pub fn mysql_client_invocation_redacted(command: &std::process::Command) -> String {
    let program = command.get_program().to_string_lossy();
    let args: Vec<String> = command
        .get_args()
        .map(|arg| {
            let s = arg.to_string_lossy();
            if s.contains("xampp-toolbox-mysql-") && s.ends_with(".cnf") {
                return "<password.cnf>".into();
            }
            if s.starts_with("--defaults-extra-file=") || s.starts_with("--defaults-file=") {
                return if s.starts_with("--defaults-extra-file=") {
                    "--defaults-extra-file=<password.cnf>".into()
                } else {
                    "--defaults-file=<password.cnf>".into()
                };
            }
            s.into_owned()
        })
        .collect();
    format!("{} {}", program, args.join(" "))
}

pub(crate) fn maybe_log_mysql_client_failure(
    command: &std::process::Command,
    stdout: &str,
    stderr: &str,
) {
    if std::env::var("XAMPP_TOOLBOX_MYSQL_DEBUG")
        .ok()
        .filter(|v| v == "1")
        .is_none()
    {
        return;
    }
    let log_path = std::env::temp_dir().join("xampp-toolbox-mysql-client.log");
    let body = format!(
        "invocation: {}\nstdout:\n{}\nstderr:\n{}\n---\n",
        mysql_client_invocation_redacted(command),
        stdout,
        stderr
    );
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let _ = file.write_all(body.as_bytes());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointConfidence {
    pub apache_config_found: bool,
    pub apache_listen_parsed: bool,
    pub apache_has_includes: bool,
    /// `Include` present but no `Listen` found in main or one-level includes.
    pub apache_includes_unresolved: bool,
    pub mariadb_config_found: bool,
    pub mariadb_needs_manual_review: bool,
}

pub fn endpoint_confidence(production_root: &Path) -> EndpointConfidence {
    let httpd = production_root.join("apache\\conf\\httpd.conf");
    let apache_config_found = httpd.is_file();
    let text = std::fs::read_to_string(&httpd).unwrap_or_default();
    let listen_re = Regex::new(r"(?m)^[ \t]*Listen[ \t]+").unwrap();
    let apache_root = production_root.join("apache");
    let apache_has_includes = text.lines().any(|l| {
        let t = l.trim_start();
        t.starts_with("Include") || t.starts_with("IncludeOptional")
    });
    let mut any_listen = listen_re.is_match(&text);
    if !any_listen {
        for inc in direct_include_paths(&text, &apache_root) {
            if let Ok(body) = std::fs::read_to_string(&inc) {
                if listen_re.is_match(&body) {
                    any_listen = true;
                    break;
                }
            }
        }
    }
    let apache_includes_unresolved = apache_has_includes && !any_listen;
    let ini = production_root.join("mysql\\bin\\my.ini");
    let mariadb_config_found = ini.is_file();
    let ini_text = std::fs::read_to_string(&ini).unwrap_or_default();
    let mariadb_needs_manual_review = ini_text
        .lines()
        .any(|l| l.trim_start().starts_with("!include"))
        || ini_text.lines().any(|line| {
            let group = line.trim().to_ascii_lowercase();
            ["[mysqld-", "[server-", "[mariadb-", "[mariadbd-"]
                .iter()
                .any(|prefix| group.starts_with(prefix))
        });
    EndpointConfidence {
        apache_config_found,
        apache_listen_parsed: any_listen,
        apache_has_includes,
        apache_includes_unresolved,
        mariadb_config_found,
        mariadb_needs_manual_review,
    }
}

/// Returns a guard that must live until the child process exits.
pub fn configure_client(
    command: &mut std::process::Command,
    root: &Path,
    password: Option<&str>,
) -> crate::Result<Option<MysqlClientDefaults>> {
    let text = std::fs::read_to_string(root.join("mysql\\bin\\my.ini")).unwrap_or_default();
    if text.lines().any(|l| l.trim_start().starts_with("!include")) {
        return Err(crate::MigrateError::GateBlocked(
            "MariaDB config includes require explicit endpoint review before automatic export"
                .into(),
        ));
    }
    if text.lines().any(|line| {
        let group = line.trim().to_ascii_lowercase();
        ["[mysqld-", "[server-", "[mariadb-", "[mariadbd-"]
            .iter()
            .any(|prefix| group.starts_with(prefix))
    }) {
        return Err(crate::MigrateError::GateBlocked(
            "version-specific database server groups require explicit endpoint review before export"
                .into(),
        ));
    }
    if let Some(port) = server_setting(&text, "port") {
        if port.parse::<u16>().ok().filter(|port| *port > 0).is_none() {
            return Err(crate::MigrateError::GateBlocked(
                "invalid production database port".into(),
            ));
        }
    }
    if let Some(bind) = server_setting(&text, "bind-address") {
        if bind != "*" && bind.parse::<IpAddr>().is_err() {
            return Err(crate::MigrateError::GateBlocked(
                "hostname/multiple database bind addresses require explicit endpoint review".into(),
            ));
        }
    }
    configure_client_for(command, &parse_mariadb_endpoint(root), password)
}

/// Client options for one explicitly chosen server. No option file decides
/// which server is reached: host, port and protocol are always on the command
/// line, so a missing or edited `my.ini` can't redirect the client (to
/// production's 3306, say). Returns a guard that must live until the child exits.
pub fn configure_client_for(
    command: &mut std::process::Command,
    endpoint: &Endpoint,
    password: Option<&str>,
) -> crate::Result<Option<MysqlClientDefaults>> {
    if endpoint.port == 0 {
        return Err(crate::MigrateError::GateBlocked(
            "the database endpoint has no port; nothing was sent".into(),
        ));
    }
    let host = if endpoint.host.is_unspecified() {
        if endpoint.host.is_ipv6() {
            "::1".into()
        } else {
            "127.0.0.1".into()
        }
    } else {
        endpoint.host.to_string()
    };
    command.env_remove("MYSQL_PWD");
    let defaults = if let Some(password) = password {
        let path = MysqlClientDefaults::write(password)
            .map_err(|e| crate::MigrateError::Other(e.to_string()))?;
        push_mysql_password_extra_file_first(command, path.path());
        // Do not pass `--no-defaults` here: it disables `--defaults-extra-file` on
        // MariaDB/MySQL clients and breaks password-only cnf files.
        Some(path)
    } else {
        command.arg("--no-defaults");
        None
    };
    command.args([
        "--protocol=tcp",
        &format!("--host={host}"),
        &format!("--port={}", endpoint.port),
        "--user=root",
    ]);
    Ok(defaults)
}

fn parse_listen_host(raw: Option<&str>) -> IpAddr {
    match raw {
        None | Some("*") => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        Some(s) => s.parse().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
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

    #[test]
    fn an_explicit_endpoint_ignores_every_option_file() {
        let base =
            std::env::temp_dir().join(format!("xampp-client-for-{:016x}", rand::random::<u64>()));
        write(
            &base,
            "mysql/bin/my.ini",
            "[client]\nport=3306\n[mysqld]\nport=3306\n",
        );
        let mut command = std::process::Command::new(base.join("mysql/bin/mysql.exe"));
        let _defaults =
            configure_client_for(&mut command, &Endpoint::loopback(3310), Some("pw")).unwrap();
        let args: Vec<String> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--host=127.0.0.1".to_string()), "{args:?}");
        assert!(args.contains(&"--port=3310".to_string()), "{args:?}");
        assert!(args.contains(&"--protocol=tcp".to_string()), "{args:?}");
        assert!(!args.iter().any(|a| a.contains("3306")), "{args:?}");
        assert!(configure_client_for(
            &mut std::process::Command::new("x"),
            &Endpoint::loopback(0),
            None
        )
        .is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn sweep_only_matches_its_own_password_files() {
        assert_eq!(
            client_defaults_pid("xampp-toolbox-mysql-1234-00ff00ff00ff00ff.cnf"),
            Some(1234)
        );
        assert_eq!(client_defaults_pid("xampp-toolbox-mysql-client.log"), None);
        assert_eq!(
            client_defaults_pid("xampp-toolbox-mysql-1234-notes.cnf"),
            None
        );
        assert_eq!(client_defaults_pid("other-1234-00ff00ff00ff00ff.cnf"), None);
    }

    fn write(p: &Path, rel: &str, text: &str) {
        let path = p.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn option_file_passwords_are_quoted_so_comments_and_spaces_survive() {
        assert_eq!(quoted_option_value("ab#cd"), r#""ab#cd""#);
        assert_eq!(quoted_option_value(" lead;trail "), r#"" lead;trail ""#);
        assert_eq!(quoted_option_value(r#"q"u'o\te"#), r#""q\"u'o\\te""#);
        assert_eq!(quoted_option_value("a\r\nb"), r#""a\r\nb""#);
        assert_eq!(quoted_option_value(r"ends\"), r#""ends\\""#);
        assert_eq!(quoted_option_value(""), r#""""#);
    }

    #[test]
    fn password_file_appends_its_group_to_a_base_and_is_removed_on_drop() {
        let file =
            MysqlClientDefaults::write_group("[mysqld]\nport=3306", "mariabackup", "p#w").unwrap();
        let path = file.path().to_path_buf();
        assert!(path.starts_with(std::env::temp_dir()));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[mysqld]\nport=3306\n[mariabackup]\npassword=\"p#w\"\n"
        );
        drop(file);
        assert!(!path.exists());
        let client = MysqlClientDefaults::write("x").unwrap();
        assert_eq!(
            std::fs::read_to_string(client.path()).unwrap(),
            "[client]\npassword=\"x\"\n"
        );
    }

    #[test]
    fn parses_listen_and_mariadb_bind() {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-endpoints-{}",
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

    #[test]
    fn parses_listen_from_one_level_include() {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-endpoints-inc-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write(&root, "apache\\conf\\extra\\ssl.conf", "Listen 443\r\n");
        write(
            &root,
            "apache\\conf\\httpd.conf",
            "Include conf/extra/ssl.conf\r\n",
        );
        let apache = parse_apache_listen_endpoints(&root);
        assert!(apache.iter().any(|e| e.port == 443));
        let conf = endpoint_confidence(&root);
        assert!(!conf.apache_includes_unresolved);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_listen_from_a_quoted_include_as_stock_xampp_writes_them() {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-endpoints-quoted-{:016x}",
            rand::random::<u64>()
        ));
        write(
            &root,
            "apache\\conf\\extra\\httpd-xampp.conf",
            "Listen 8081\r\n",
        );
        write(
            &root,
            "apache\\conf\\httpd.conf",
            "Listen 80\r\nInclude \"conf/extra/httpd-xampp.conf\"\r\nInclude \"\"\r\n",
        );
        let ports: Vec<u16> = parse_apache_listen_endpoints(&root)
            .iter()
            .map(|e| e.port)
            .collect();
        assert!(ports.contains(&80) && ports.contains(&8081), "{ports:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
