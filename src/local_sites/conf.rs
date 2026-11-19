//! Apache config for local domains: a file this app owns
//! (`conf/extra/xampp-toolbox-sites.conf`), included once from `httpd.conf`.

use serde::{Deserialize, Serialize};

use crate::error::{MigrateError, Result};

/// Relative to `apache\conf`.
pub const SITES_CONF: &str = "extra/xampp-toolbox-sites.conf";
pub const INCLUDE_MARKER: &str = "# xampp-toolbox local domains: their virtual hosts";
pub const INCLUDE_LINE: &str = "Include conf/extra/xampp-toolbox-sites.conf";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Site {
    pub domain: String,
    pub folder: std::path::PathBuf,
    pub https: bool,
    /// Optional old URL prefixes, each mapped only to this site's own folder.
    #[serde(default)]
    pub path_prefixes: Vec<String>,
    /// Let other devices on the network open this site. Off by default: the
    /// site is then served to this computer only.
    #[serde(default)]
    pub lan: bool,
    pub added_at: chrono::DateTime<chrono::Utc>,
}

pub struct Ports {
    pub http: u16,
    pub https: Option<u16>,
}

/// Where the certificate Local HTTPS made lives (forward slashes).
pub struct CertFiles {
    pub crt: String,
    pub key: String,
}

fn fwd(p: &std::path::Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// Apache `"..."` path token; rejects `"` so the config can't break.
pub fn apache_quoted_path(path: &str) -> Result<String> {
    if path.contains('"') {
        return Err(MigrateError::GateBlocked(format!(
            "The folder path contains a double quote (\") character, which Apache can't use in a site: {path}"
        )));
    }
    Ok(path.to_string())
}

/// A managed site is served to this computer only (`Require local`) unless
/// the operator turned on LAN access for it: the vhosts bind every
/// interface, so LAN peers must not reach a site by default.
/// No `Indexes`/`ExecCGI`/`Includes`; `AllowOverride All` stays for `.htaccess`.
fn directory_block(folder: &str, lan: bool) -> Result<String> {
    let folder = apache_quoted_path(folder)?;
    let require = if lan { "Require all granted" } else { "Require local" };
    Ok(format!(
        "    <Directory \"{folder}\">
        Options FollowSymLinks
        AllowOverride All
        {require}
    </Directory>
"
    ))
}

/// The whole sites file. `default_htdocs`: when Apache has no other
/// virtual host on the HTTP port, the first one listed becomes the default
/// for every name, so `localhost` (serving `htdocs`) goes first to keep
/// `http://localhost/` as it was. Every site is served to this
/// computer only unless its `lan` option is on.
pub fn sites_conf(
    sites: &[Site],
    ports: &Ports,
    cert: Option<&CertFiles>,
    htdocs: &std::path::Path,
    default_htdocs: bool,
) -> Result<String> {
    let mut out = String::from(
        "# Managed by XAMPP Toolbox (Local domains). Changes made here are replaced\n\
         # the next time a site is added or removed in the app.\n\n",
    );
    if default_htdocs {
        let doc = apache_quoted_path(&fwd(htdocs))?;
        out.push_str(&format!(
            "# Default site, so http://localhost/ still serves htdocs.\n<VirtualHost *:{}>\n    \
             ServerName localhost\n    DocumentRoot \"{doc}\"\n</VirtualHost>\n\n",
            ports.http,
        ));
    }
    for site in sites {
        let folder = apache_quoted_path(&fwd(&site.folder))?;
        let prefixes = super::paths::validate_prefixes(&site.path_prefixes, &site.folder)?;
        let aliases: String = prefixes
            .iter()
            .map(|prefix| {
                format!(
                    "    Alias \"{prefix}\" \"{}/\"\n",
                    folder.trim_end_matches('/')
                )
            })
            .collect();
        let dir = directory_block(&folder, site.lan)?;
        out.push_str(&format!(
            "<VirtualHost *:{}>\n    ServerName {}\n    DocumentRoot \"{folder}\"\n{aliases}{dir}</VirtualHost>\n",
            ports.http,
            site.domain,
        ));
        if let (true, Some(port), Some(cert)) = (site.https, ports.https, cert) {
            out.push_str(&format!(
                "<VirtualHost *:{port}>\n    ServerName {}\n    DocumentRoot \"{folder}\"\n    SSLEngine on\n    \
                 SSLCertificateFile \"{}\"\n    SSLCertificateKeyFile \"{}\"\n{aliases}{dir}</VirtualHost>\n",
                site.domain,
                cert.crt,
                cert.key,
            ));
        }
        out.push('\n');
    }
    Ok(out)
}

/// `httpd.conf` with the include added at the end (once), or removed.
pub fn with_include(httpd_conf: &str, present: bool) -> String {
    // Already there: leave it where the operator keeps it (they may have
    // moved it above their own virtual hosts to choose the default site).
    if present
        && httpd_conf
            .lines()
            .any(|l| l.trim().eq_ignore_ascii_case(INCLUDE_LINE))
    {
        return httpd_conf.to_string();
    }
    let eol = if httpd_conf.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut out: String = httpd_conf
        .split_inclusive('\n')
        .filter(|l| {
            let t = l.trim();
            t != INCLUDE_MARKER && !t.eq_ignore_ascii_case(INCLUDE_LINE)
        })
        .collect();
    if present {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str(eol);
        }
        out.push_str(&format!("{INCLUDE_MARKER}{eol}{INCLUDE_LINE}{eol}"));
    }
    out
}

/// The first active `Listen` port.
pub fn http_port(httpd_conf: &str) -> Option<u16> {
    crate::local_https::apache_conf::https_port(httpd_conf)
}

/// Whether some active `<VirtualHost>` in `text` answers on `port` (so it,
/// not ours, is the default there).
pub fn has_vhost_on(text: &str, port: u16) -> bool {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .any(|l| {
            let lower = l.to_ascii_lowercase();
            lower.starts_with("<virtualhost")
                && lower[12..]
                    .trim_end_matches('>')
                    .split_whitespace()
                    .any(|addr| {
                        addr.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) == Some(port)
                    })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn site(domain: &str, https: bool) -> Site {
        Site {
            domain: domain.into(),
            folder: PathBuf::from(format!(
                r"D:\xampp\htdocs\{}",
                domain.split('.').next().unwrap()
            )),
            https,
            path_prefixes: Vec::new(),
            lan: false,
            added_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn compatibility_aliases_keep_the_root_and_apply_to_both_protocols() {
        let root =
            std::env::temp_dir().join(format!("sites-conf-alias-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let mut site = site("dashboard.test", true);
        site.folder = root.clone();
        site.path_prefixes = vec!["/dashboard/".into()];
        let text = sites_conf(
            &[site],
            &Ports {
                http: 80,
                https: Some(443),
            },
            Some(&CertFiles {
                crt: "cert.pem".into(),
                key: "key.pem".into(),
            }),
            &root.join("htdocs"),
            false,
        )
        .unwrap();
        assert_eq!(text.matches("Alias \"/dashboard/\"").count(), 2);
        assert_eq!(
            text.matches(&format!("DocumentRoot \"{}\"", fwd(&root)))
                .count(),
            2
        );
        assert!(!text.contains("Redirect"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn old_site_records_default_to_no_compatibility_paths() {
        let mut value = serde_json::to_value(site("old.test", false)).unwrap();
        value.as_object_mut().unwrap().remove("path_prefixes");
        let restored: Site = serde_json::from_value(value).unwrap();
        assert!(restored.path_prefixes.is_empty());
    }

    #[test]
    fn writes_localhost_first_then_each_site() {
        let cert = CertFiles {
            crt: "C:/x/server.crt".into(),
            key: "C:/x/server.key".into(),
        };
        let text = sites_conf(
            &[site("mysite.test", true), site("other.test", false)],
            &Ports {
                http: 80,
                https: Some(443),
            },
            Some(&cert),
            Path::new(r"D:\xampp\htdocs"),
            true,
        )
        .unwrap();
        let localhost = text.find("ServerName localhost").unwrap();
        assert!(
            localhost < text.find("ServerName mysite.test").unwrap(),
            "default first"
        );
        assert!(text.contains("DocumentRoot \"D:/xampp/htdocs/mysite\""));
        assert!(text.contains("<VirtualHost *:443>\n    ServerName mysite.test"));
        assert!(
            !text.contains("<VirtualHost *:443>\n    ServerName other.test"),
            "HTTP only"
        );
        assert_eq!(
            text.matches("SSLCertificateFile \"C:/x/server.crt\"")
                .count(),
            1
        );
        assert_eq!(text.matches("Require all granted").count(), 0);
        assert_eq!(text.matches("Require local").count(), 3);
        assert!(
            !text.contains("Indexes") && !text.contains("ExecCGI") && !text.contains("Includes")
        );
        let no_default = sites_conf(
            &[site("a.test", false)],
            &Ports {
                http: 8183,
                https: None,
            },
            None,
            Path::new(r"D:\xampp\htdocs"),
            false,
        )
        .unwrap();
        assert!(!no_default.contains("localhost"));
        assert!(no_default.contains("<VirtualHost *:8183>"));
    }

    #[test]
    fn every_managed_folder_is_served_to_this_computer_only() {
        let mut outside = site("tools.test", false);
        outside.folder = PathBuf::from(r"D:\xampp\projects\tools");
        let ports = Ports {
            http: 80,
            https: None,
        };
        let text = sites_conf(
            &[site("shop.test", false), outside],
            &ports,
            None,
            Path::new(r"D:\xampp\htdocs"),
            false,
        )
        .unwrap();
        let tools = &text[text.find("ServerName tools.test").unwrap()..];
        assert!(
            tools.contains("Require local") && !tools.contains("Require all granted"),
            "{text}"
        );
        let shop = &text[text.find("ServerName shop.test").unwrap()
            ..text.find("ServerName tools.test").unwrap()];
        assert!(
            shop.contains("Require local") && !shop.contains("Require all granted"),
            "{text}"
        );
    }

    #[test]
    fn only_a_site_with_lan_access_turned_on_is_open_to_the_network() {
        let mut open = site("open.test", true);
        open.lan = true;
        let ports = Ports {
            http: 80,
            https: Some(443),
        };
        let cert = CertFiles {
            crt: "cert.pem".into(),
            key: "key.pem".into(),
        };
        let text = sites_conf(
            &[open, site("closed.test", true)],
            &ports,
            Some(&cert),
            Path::new(r"D:\xampp\htdocs"),
            false,
        )
        .unwrap();
        let split = text.find("ServerName closed.test").unwrap();
        let (open_part, closed_part) = text.split_at(split);
        // Both the HTTP and the HTTPS virtual host of each site follow its setting.
        assert_eq!(open_part.matches("Require all granted").count(), 2, "{text}");
        assert_eq!(open_part.matches("Require local").count(), 0, "{text}");
        assert_eq!(closed_part.matches("Require local").count(), 2, "{text}");
        assert_eq!(closed_part.matches("Require all granted").count(), 0, "{text}");
    }

    #[test]
    fn a_site_saved_before_the_lan_option_loads_as_this_computer_only() {
        let old = r#"{"domain":"a.test","folder":"D:\\xampp\\htdocs\\a","https":false,
            "added_at":"2026-01-01T00:00:00Z"}"#;
        let site: Site = serde_json::from_str(old).unwrap();
        assert!(!site.lan);
    }

    #[test]
    fn include_is_added_once_and_removed() {
        let conf = "Listen 80\r\nInclude conf/extra/httpd-ssl.conf\r\n";
        let with = with_include(conf, true);
        assert!(with.ends_with(&format!("{INCLUDE_MARKER}\r\n{INCLUDE_LINE}\r\n")));
        assert_eq!(with_include(&with, true), with);
        assert_eq!(with_include(&with, false), conf);
        // An include the operator moved up, above their own host, stays there.
        let moved = format!("Listen 80\r\n{INCLUDE_MARKER}\r\n{INCLUDE_LINE}\r\n<VirtualHost *:80>\r\n</VirtualHost>\r\n");
        assert_eq!(with_include(&moved, true), moved);
        assert!(!with_include(&moved, false).contains(INCLUDE_LINE));
    }

    #[test]
    fn finds_ports_and_existing_hosts() {
        assert_eq!(http_port("#Listen 1\nListen 127.0.0.1:8183\n"), Some(8183));
        assert!(has_vhost_on("<VirtualHost *:80>\n</VirtualHost>\n", 80));
        assert!(has_vhost_on("<VirtualHost 127.0.0.1:80 [::1]:80>\n", 80));
        assert!(!has_vhost_on(
            "##<VirtualHost *:80>\n<VirtualHost *:443>\n",
            80
        ));
    }

    #[test]
    fn rejects_paths_with_double_quotes() {
        let mut s = site("bad.test", false);
        s.folder = PathBuf::from(r#"D:\xampp\htdocs\bad"quote"#);
        assert!(sites_conf(
            &[s],
            &Ports {
                http: 80,
                https: None
            },
            None,
            Path::new(r"D:\xampp\htdocs"),
            false
        )
        .is_err());
    }
}
