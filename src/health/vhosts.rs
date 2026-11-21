//! Map named hosts to their configured local endpoints, never to the primary
//! port merely because ServerName omitted a port.
use super::{
    apache_config_files_to_scan, host_name_only, parse_server_names, vhost_port_for_name,
    HttpProbeTarget,
};
use std::{
    collections::HashSet,
    net::IpAddr,
    path::{Path, PathBuf},
};

pub(super) fn vhost_targets(root: &Path, primary_port: u16) -> Vec<HttpProbeTarget> {
    let mut targets = Vec::new();
    let mut included = HashSet::new();
    let mut budget = super::MAX_SCANNED_CONFIGS;
    let mut text = String::new();
    for file in apache_config_files_to_scan(root) {
        if !included.contains(&file.canonicalize().unwrap_or(file.clone())) {
            expand_config(
                &file,
                &root.join("apache"),
                &mut HashSet::new(),
                &mut included,
                &mut budget,
                &mut text,
            );
        }
    }
    for host in crate::local_https::apache_conf::vhosts("", &text) {
        let scheme = if host.ssl { "https" } else { "http" };
        for binding in host.address.split_whitespace() {
            let Some((address, port)) = binding.rsplit_once(':') else {
                continue;
            };
            let Ok(port) = port.parse::<u16>() else {
                continue;
            };
            if port == 0 {
                continue;
            }
            let address = address.trim_matches(['[', ']']);
            let ip: IpAddr = match address {
                "*" | "_default_" | "localhost" => "127.0.0.1".parse().unwrap(),
                _ => match address.parse() {
                    Ok(ip) => ip,
                    // A hostname binding cannot safely be guessed to mean
                    // loopback. Such layouts need an explicit probe URL.
                    Err(_) => continue,
                },
            };
            let ip = if ip.is_unspecified() {
                if ip.is_ipv6() {
                    "::1".parse().unwrap()
                } else {
                    "127.0.0.1".parse().unwrap()
                }
            } else {
                ip
            };
            for name in host.server_name.iter().chain(&host.aliases) {
                add(&mut targets, name, scheme, ip, port);
            }
        }
    }
    // Preserve main-server names, but do not reinterpret a virtual
    // host's names as main-server names on the primary listener.
    let mut inside = false;
    let mut global = String::new();
    for line in text.lines() {
        let lower = line.trim().to_ascii_lowercase();
        if lower.starts_with("<virtualhost") {
            inside = true;
        }
        if !inside {
            global.push_str(line);
            global.push('\n');
        }
        if lower.starts_with("</virtualhost") {
            inside = false;
        }
    }
    for name in parse_server_names(&global) {
        add(
            &mut targets,
            &name,
            "http",
            "127.0.0.1".parse().unwrap(),
            vhost_port_for_name(&name, primary_port),
        );
    }
    targets.sort_by(|a, b| (&a.url, &a.host_header).cmp(&(&b.url, &b.host_header)));
    targets.dedup();
    targets
}

/// Expand includes in place so a ServerName or SSLEngine in an included
/// file keeps the enclosing VirtualHost's bindings. Loops and total work
/// remain bounded just like the existing config scanner.
fn expand_config(
    file: &Path,
    apache: &Path,
    active: &mut HashSet<PathBuf>,
    included: &mut HashSet<PathBuf>,
    budget: &mut usize,
    out: &mut String,
) {
    let file = file.canonicalize().unwrap_or_else(|_| file.to_owned());
    if *budget == 0 || !active.insert(file.clone()) {
        return;
    }
    *budget -= 1;
    included.insert(file.clone());
    if let Ok(text) = std::fs::read_to_string(&file) {
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some((directive, args)) = trimmed.split_once(char::is_whitespace) {
                if ["include", "includeoptional"].contains(&directive.to_ascii_lowercase().as_str())
                {
                    let arg = args
                        .trim()
                        .trim_matches('"')
                        .replace("${SRVROOT}", &apache.to_string_lossy().replace('\\', "/"));
                    let target = PathBuf::from(arg);
                    let target = if target.is_absolute() {
                        target
                    } else {
                        apache.join(target)
                    };
                    let mut paths = super::expand_include(&target);
                    paths.sort();
                    for path in paths {
                        expand_config(&path, apache, active, included, budget, out);
                    }
                    continue;
                }
            }
            out.push_str(line);
            out.push('\n');
        }
    }
    active.remove(&file);
}

fn add(out: &mut Vec<HttpProbeTarget>, name: &str, scheme: &str, ip: IpAddr, port: u16) {
    let name = host_name_only(name).to_ascii_lowercase();
    if name.is_empty()
        || name.contains(['*', '?'])
        || crate::local_https::apache_conf::is_placeholder(&name)
    {
        return;
    }
    let address = match ip {
        IpAddr::V4(_) => ip.to_string(),
        IpAddr::V6(_) => format!("[{ip}]"),
    };
    let default_port = if scheme == "https" { 443 } else { 80 };
    let authority = if port == default_port {
        address
    } else {
        format!("{address}:{port}")
    };
    out.push(HttpProbeTarget {
        url: format!("{scheme}://{authority}/"),
        host_header: Some(name),
        body_contains: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_aliases_and_tls_are_kept_instead_of_using_the_primary_port() {
        let root =
            std::env::temp_dir().join(format!("health-vhosts-{:016x}", rand::random::<u64>()));
        let conf = root.join("apache/conf");
        std::fs::create_dir_all(&conf).unwrap();
        std::fs::write(
            conf.join("httpd.conf"),
            "Listen 8080\nInclude conf/sites.conf\n",
        )
        .unwrap();
        std::fs::write(conf.join("sites.conf"), "<VirtualHost *:8081 127.0.0.2:8082>\nServerName shop.test:9999\nServerAlias www.shop.test other.test *.wild.test\n</VirtualHost>\n<VirtualHost [::1]:8443>\nServerName secure.test\nSSLEngine on\n</VirtualHost>\n").unwrap();
        let targets = vhost_targets(&root, 8080);
        assert_eq!(targets.len(), 7, "{targets:?}");
        for name in ["shop.test", "www.shop.test", "other.test"] {
            for url in ["http://127.0.0.1:8081/", "http://127.0.0.2:8082/"] {
                assert!(
                    targets
                        .iter()
                        .any(|t| t.url == url && t.host_header.as_deref() == Some(name)),
                    "{targets:?}"
                );
            }
        }
        assert!(targets
            .iter()
            .any(|t| t.url == "https://[::1]:8443/"
                && t.host_header.as_deref() == Some("secure.test")));
        assert!(!targets
            .iter()
            .any(|t| t.url.contains(":8080/") || t.url.contains(":9999/")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn included_names_and_tls_keep_the_enclosing_virtual_host() {
        let root = std::env::temp_dir().join(format!(
            "health-vhosts-includes-{:016x}",
            rand::random::<u64>()
        ));
        let conf = root.join("apache/conf");
        std::fs::create_dir_all(&conf).unwrap();
        std::fs::write(conf.join("httpd.conf"), "Listen 8080\n<VirtualHost *:8443>\nInclude conf/name.conf\n</VirtualHost>\n<VirtualHost *:9443>\nInclude conf/name.conf\n</VirtualHost>\n").unwrap();
        std::fs::write(
            conf.join("name.conf"),
            "ServerName included.test\nSSLEngine on\nInclude conf/name.conf\n",
        )
        .unwrap();
        let targets = vhost_targets(&root, 8080);
        assert_eq!(targets.len(), 2, "{targets:?}");
        assert_eq!(targets[0].url, "https://127.0.0.1:8443/");
        assert_eq!(targets[1].url, "https://127.0.0.1:9443/");
        assert!(targets
            .iter()
            .all(|t| t.host_header.as_deref() == Some("included.test")));
        std::fs::remove_dir_all(root).unwrap();
    }
}
