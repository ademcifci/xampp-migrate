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
    /// Serve this site to this computer only (`Require local`). New sites
    /// default to this for a folder outside `htdocs` (stock XAMPP serves
    /// nothing else); inside `htdocs` other devices can open it, as in XAMPP.
    #[serde(default)]
    pub local_only: bool,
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
    if path.contains(['[', ']']) {
        return Err(MigrateError::GateBlocked(format!(
            "The folder path contains [ or ], which Apache treats as a wildcard; rename the folder before adding this site: {path}"
        )));
    }
    if path.contains('"') {
        return Err(MigrateError::GateBlocked(format!(
            "The folder path contains a double quote (\") character, which Apache can't use in a site: {path}"
        )));
    }
    Ok(path.to_string())
}

/// Like stock XAMPP, a managed site is open to every device that can reach
/// this computer, unless the operator restricted it (`local_only`) to this
/// computer (`Require local`).
/// No `Indexes`/`ExecCGI`/`Includes`; `AllowOverride All` stays for `.htaccess`.
fn directory_block(folder: &str, local_only: bool) -> Result<String> {
    let folder = apache_quoted_path(folder)?;
    let require = if local_only {
        "Require local"
    } else {
        "Require all granted"
    };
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
/// `http://localhost/` as it was. Every site is open to the network unless
/// its `local_only` option is on (then only this computer can open it).
pub fn sites_conf(
    sites: &[Site],
    ports: &Ports,
    cert: Option<&CertFiles>,
    htdocs: &std::path::Path,
    default_htdocs: bool,
) -> Result<String> {
    // Inspect every reachable URL route once for all restricted sites.
    // Bound traversal and refuse cycles rather than silently skipping routes.
    let links = if sites.iter().any(|site| site.local_only) {
        htdocs_links(htdocs, 250_000)?
    } else {
        Vec::new()
    };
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
        // Syntax only: whether a prefix hides a real folder is checked when
        // the site is added or edited, and reported (not refused) for sites
        // already saved, so one site can't block changes to the others.
        let prefixes = super::paths::validate_prefix_syntax(&site.path_prefixes)?;
        let aliases: String = prefixes
            .iter()
            .map(|prefix| {
                format!(
                    "    Alias \"{prefix}\" \"{}/\"\n",
                    folder.trim_end_matches('/')
                )
            })
            .collect();
        let dir = directory_block(&folder, site.local_only)?;
        let location = if site.local_only {
            local_location("/")
        } else {
            managed_route_restrictions(site, sites)?
        };
        let marker = site_marker(&site.domain);
        out.push_str(&format!(
            "<VirtualHost *:{}>\n    ServerName {}\n    DocumentRoot \"{folder}\"\n{marker}{aliases}{dir}{location}</VirtualHost>\n",
            ports.http,
            site.domain,
        ));
        if let (true, Some(port), Some(cert)) = (site.https, ports.https, cert) {
            out.push_str(&format!(
                "<VirtualHost *:{port}>\n    ServerName {}\n    DocumentRoot \"{folder}\"\n    SSLEngine on\n    \
                 SSLCertificateFile \"{}\"\n    SSLCertificateKeyFile \"{}\"\n{marker}{aliases}{dir}{location}</VirtualHost>\n",
                site.domain,
                cert.crt,
                cert.key,
            ));
        }
        // A folder inside htdocs is also served by the default host at
        // http://<this computer>/<folder>/, which stock XAMPP opens to the
        // network. For a this-computer-only site, restrict the folder itself
        // (outside any virtual host), so every route to it is local.
        if site.local_only && super::lexically_under(&site.folder, htdocs) {
            out.push_str(&htdocs_location(&site.folder, htdocs)?);
            out.push_str(&format!(
                "# {} is for this computer only, so is its folder at http://<this computer>/…/\n\
                 <Directory \"{folder}\">\n    Require local\n</Directory>\n",
                site.domain
            ));
        }
        // A junction anywhere under htdocs that exposes this folder or part
        // of it is another such address: Apache matches
        // <Directory> by the path it served, not the junction's target.
        if site.local_only {
            for route in htdocs_routes_to(&site.folder, &links)? {
                out.push_str(&htdocs_location(&route, htdocs)?);
                let route = apache_quoted_path(&fwd(&route))?;
                out.push_str(&format!(
                    "# {} is for this computer only, so is the link to its folder in htdocs\n\
                     <Directory \"{route}\">\n    Require local\n</Directory>\n",
                    site.domain
                ));
            }
        }
        out.push('\n');
    }
    Ok(out)
}

/// Location authorization is merged after .htaccess, so project grants
/// cannot replace the network restriction. Keep project denials intact.
fn local_location(path: &str) -> String {
    format!("    <Location \"{path}\">\n        AuthMerging And\n        Require local\n    </Location>\n")
}

/// A public domain can also serve a restricted site's folder, directly or
/// through links. Its URL space starts at its own document root, not htdocs.
/// Include compatibility aliases, and merge after project authorization.
fn managed_route_restrictions(site: &Site, sites: &[Site]) -> Result<String> {
    if !sites.iter().any(|s| s.local_only) {
        return Ok(String::new());
    }
    let root = crate::safety_io::normalized(&site.folder)?;
    let links = htdocs_links(&site.folder, 250_000)?;
    let mut routes = Vec::new();
    for restricted in sites.iter().filter(|s| s.local_only) {
        let target = crate::safety_io::normalized(&restricted.folder)?;
        if let Ok(relative) = target.strip_prefix(&root) {
            routes.push(site.folder.join(relative));
        } else if root.starts_with(&target) {
            // A public domain rooted inside a protected site exposes all of it.
            routes.push(site.folder.clone());
        }
        routes.extend(htdocs_routes_to(&restricted.folder, &links)?);
    }
    let mut urls = Vec::new();
    let mut prefixes = super::paths::validate_prefix_syntax(&site.path_prefixes)?;
    prefixes.push("/".into());
    for route in routes {
        let relative = route.strip_prefix(&site.folder).map_err(|_| {
            MigrateError::GateBlocked("restricted site route is outside its document root".into())
        })?;
        let relative = fwd(relative);
        for prefix in &prefixes {
            urls.push(
                format!("{prefix}{relative}")
                    .trim_end_matches('/')
                    .to_owned(),
            );
        }
    }
    urls.sort();
    urls.dedup();
    Ok(urls.into_iter().map(|url| {
        let pattern = if url.is_empty() { "^/".into() } else {
            format!("(?i)^{}(?:/|$)", regex::escape(&url))
        };
        format!("    <LocationMatch \"{pattern}\">\n        AuthMerging And\n        Require local\n    </LocationMatch>\n")
    }).collect())
}

fn htdocs_location(folder: &std::path::Path, htdocs: &std::path::Path) -> Result<String> {
    let root = fwd(htdocs);
    let folder = fwd(folder);
    let relative = folder
        .get(root.trim_end_matches('/').len()..)
        .ok_or_else(|| MigrateError::GateBlocked("site route is outside htdocs".into()))?;
    // A Location without a trailing slash covers both /shop and /shop/.
    // Regex boundaries also avoid restricting /shop-other by accident.
    let route = regex::escape(&format!("/{}", relative.trim_matches('/')));
    Ok(format!("<LocationMatch \"(?i)^{route}(?:/|$)\">\n    AuthMerging And\n    Require local\n</LocationMatch>\n"))
}

/// Links reachable through htdocs, preserving URL paths and physical targets.
/// An incomplete scan must not silently promise local-only protection.
fn htdocs_links(
    htdocs: &std::path::Path,
    limit: usize,
) -> Result<Vec<(std::path::PathBuf, std::path::PathBuf)>> {
    let refuse = |detail: String| {
        MigrateError::GateBlocked(format!(
        "Cannot verify this-computer-only access through htdocs links: {detail}. Check the folder's read access or simplify its layout before saving local domains"
    ))
    };
    match std::fs::symlink_metadata(htdocs) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(refuse(e.to_string())),
        Ok(_) if !htdocs.is_dir() => {
            return Err(refuse("htdocs is not a readable directory".into()))
        }
        Ok(_) => {}
    }
    let mut links = Vec::new();
    // Keep ancestry per URL route: a global visited set would miss a second
    // junction exposing the same physical directory at a different address.
    let mut pending = vec![(htdocs.to_path_buf(), Vec::new())];
    let mut count = 0;
    while let Some((route, mut ancestors)) = pending.pop() {
        crate::jobs::check_cancelled()?;
        let reached = crate::safety_io::normalized(&route)
            .map_err(|e| refuse(format!("{}: {e}", route.display())))?;
        if ancestors.contains(&reached) {
            return Err(refuse(format!("cycle at {}", route.display())));
        }
        if ancestors.len() >= 128 {
            return Err(refuse(format!(
                "directory depth exceeded 128 at {}",
                route.display()
            )));
        }
        ancestors.push(reached);
        let entries =
            std::fs::read_dir(&route).map_err(|e| refuse(format!("{}: {e}", route.display())))?;
        for entry in entries {
            crate::jobs::check_cancelled()?;
            let entry = entry.map_err(|e| refuse(format!("{}: {e}", route.display())))?;
            let path = entry.path();
            count += 1;
            if count > limit {
                return Err(refuse(format!(
                    "the scan exceeded {limit} entries at {}",
                    path.display()
                )));
            }
            let metadata = std::fs::symlink_metadata(&path)
                .map_err(|e| refuse(format!("{}: {e}", path.display())))?;
            let linked = metadata.file_type().is_symlink();
            #[cfg(windows)]
            let linked = {
                use std::os::windows::fs::MetadataExt;
                linked || metadata.file_attributes() & 0x400 != 0
            };
            let metadata = if linked {
                let reached = std::fs::canonicalize(&path)
                    .map_err(|e| refuse(format!("{}: {e}", path.display())))?;
                links.push((path.clone(), crate::safety_io::normalized(&reached)?));
                std::fs::metadata(&path).map_err(|e| refuse(format!("{}: {e}", path.display())))?
            } else {
                metadata
            };
            if metadata.is_dir() {
                pending.push((path, ancestors.clone()));
            }
        }
    }
    Ok(links)
}

fn htdocs_routes_to(
    folder: &std::path::Path,
    links: &[(std::path::PathBuf, std::path::PathBuf)],
) -> Result<Vec<std::path::PathBuf>> {
    let target = crate::safety_io::normalized(folder)?;
    let mut routes = Vec::new();
    for (path, reached) in links {
        if let Ok(rest) = target.strip_prefix(reached) {
            routes.push(if rest.as_os_str().is_empty() {
                path.clone()
            } else {
                path.join(rest)
            });
        } else if reached.starts_with(&target) {
            // A link to e.g. shop/uploads exposes part of the private site.
            routes.push(path.clone());
        }
    }
    routes.sort();
    routes.dedup();
    Ok(routes)
}

/// The response header each managed site adds, so the served-site check can
/// tell its answer from another virtual host's.
pub const SITE_MARKER_HEADER: &str = "X-Xampp-Toolbox-Site";

fn site_marker(domain: &str) -> String {
    format!(
        "    <IfModule headers_module>\n        Header always set {SITE_MARKER_HEADER} \"{domain}\"\n    </IfModule>\n"
    )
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
            local_only: false,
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
    fn public_parent_domains_restrict_nested_sites_and_compatibility_aliases_in_both_orders() {
        let base =
            std::env::temp_dir().join(format!("xt-nested-sites-{:016x}", rand::random::<u64>()));
        let htdocs = base.join("htdocs");
        let parent = htdocs.join("workspace");
        let private = parent.join("private-shop");
        std::fs::create_dir_all(&private).unwrap();
        let mut restricted = site("private.test", true);
        restricted.folder = private;
        restricted.local_only = true;
        let mut public = site("workspace.test", true);
        public.folder = parent;
        public.path_prefixes = vec!["/legacy/".into()];
        let ports = Ports {
            http: 80,
            https: Some(443),
        };
        let cert = CertFiles {
            crt: "cert.pem".into(),
            key: "key.pem".into(),
        };
        for sites in [
            vec![restricted.clone(), public.clone()],
            vec![public.clone(), restricted.clone()],
        ] {
            let text = sites_conf(&sites, &ports, Some(&cert), &htdocs, true).unwrap();
            for vhost in text
                .split("<VirtualHost ")
                .filter(|v| v.contains("ServerName workspace.test"))
            {
                let vhost = vhost.split("</VirtualHost>").next().unwrap();
                assert!(vhost.contains("(?i)^/private\\-shop(?:/|$)"), "{vhost}");
                assert!(
                    vhost.contains("(?i)^/legacy/private\\-shop(?:/|$)"),
                    "{vhost}"
                );
                assert!(vhost.contains("AuthMerging And"));
            }
        }
        // Changing the public root into the protected site protects its entire URL space.
        public.folder = restricted.folder.join("public");
        std::fs::create_dir_all(&public.folder).unwrap();
        let text = managed_route_restrictions(&public, &[restricted, public.clone()]).unwrap();
        assert!(text.contains("<LocationMatch \"^/\">"), "{text}");
        assert!(text.contains("(?i)^/legacy(?:/|$)"), "{text}");
        std::fs::remove_dir_all(base).unwrap();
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
        assert_eq!(text.matches("Require local").count(), 0);
        assert_eq!(text.matches("Require all granted").count(), 3);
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
    fn every_managed_folder_is_open_unless_restricted() {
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
        assert!(
            text.contains("Require all granted") && !text.contains("Require local"),
            "{text}"
        );
    }

    #[test]
    fn only_a_site_restricted_to_this_computer_gets_require_local() {
        let htdocs = std::env::temp_dir().join(format!("xt-conf-{:016x}", rand::random::<u64>()));
        let mut restricted = site("restricted.test", true);
        restricted.folder = htdocs.join("restricted");
        restricted.local_only = true;
        let ports = Ports {
            http: 80,
            https: Some(443),
        };
        let cert = CertFiles {
            crt: "cert.pem".into(),
            key: "key.pem".into(),
        };
        let text = sites_conf(
            &[restricted, site("open.test", true)],
            &ports,
            Some(&cert),
            &htdocs,
            false,
        )
        .unwrap();
        let split = text.find("ServerName open.test").unwrap();
        let (restricted_part, open_part) = text.split_at(split);
        // Both the HTTP and the HTTPS virtual host of each site follow its
        // setting, and a restricted folder inside htdocs is restricted
        // outside the virtual hosts too (its http://<pc>/<folder>/ address).
        assert_eq!(
            restricted_part.matches("Require local").count(),
            6,
            "{text}"
        );
        assert!(
            restricted_part.contains(&format!(
                "<Directory \"{}/restricted\">\n    Require local\n</Directory>",
                fwd(&htdocs)
            )),
            "{text}"
        );
        assert_eq!(
            restricted_part.matches("Require all granted").count(),
            0,
            "{text}"
        );
        assert_eq!(
            open_part.matches("Require all granted").count(),
            2,
            "{text}"
        );
        assert_eq!(open_part.matches("Require local").count(), 0, "{text}");
    }

    /// A folder outside htdocs has no other address, so its virtual hosts'
    /// own `Require local` is enough.
    #[test]
    fn a_restricted_folder_outside_htdocs_gets_no_extra_block() {
        let htdocs = std::env::temp_dir().join(format!("xt-conf-{:016x}", rand::random::<u64>()));
        let mut outside = site("outside.test", false);
        outside.folder = PathBuf::from(r"D:\projects\outside");
        outside.local_only = true;
        let ports = Ports {
            http: 80,
            https: None,
        };
        let text = sites_conf(&[outside], &ports, None, &htdocs, false).unwrap();
        assert_eq!(text.matches("Require local").count(), 2, "{text}");
    }

    /// A folder outside htdocs that a junction in htdocs leads to (directly,
    /// or through its parent) has that address restricted too.
    #[cfg(windows)]
    #[test]
    fn a_junction_in_htdocs_to_a_restricted_folder_is_restricted_too() {
        let base =
            std::env::temp_dir().join(format!("xt-sites-junction-{:016x}", rand::random::<u64>()));
        let htdocs = base.join("htdocs");
        let projects = base.join("projects");
        let shop = projects.join("shop");
        std::fs::create_dir_all(&htdocs).unwrap();
        std::fs::create_dir_all(&shop).unwrap();
        std::fs::create_dir_all(htdocs.join("plain")).unwrap();
        crate::htdocs_links::make_junction(&htdocs.join("shoplink"), &shop).unwrap();
        crate::htdocs_links::make_junction(&htdocs.join("projects"), &projects).unwrap();
        std::fs::create_dir_all(htdocs.join("group")).unwrap();
        std::fs::create_dir_all(shop.join("public")).unwrap();
        crate::htdocs_links::make_junction(&htdocs.join("group/nested"), &shop).unwrap();
        crate::htdocs_links::make_junction(&htdocs.join("child"), &shop.join("public")).unwrap();
        crate::htdocs_links::make_junction(
            &htdocs.join("mixed"),
            &PathBuf::from(shop.to_string_lossy().to_uppercase()),
        )
        .unwrap();
        crate::htdocs_links::make_junction(&htdocs.join("cycle"), &htdocs).unwrap();

        let mut restricted = site("shop.test", false);
        restricted.folder = shop.clone();
        restricted.local_only = true;
        let ports = Ports {
            http: 80,
            https: None,
        };
        let error = sites_conf(&[restricted.clone()], &ports, None, &htdocs, false).unwrap_err();
        assert!(error.to_string().contains("cycle"), "{error}");
        std::fs::remove_dir(htdocs.join("cycle")).unwrap();
        let text = sites_conf(&[restricted.clone()], &ports, None, &htdocs, false).unwrap();
        // The vhost's own rule plus one for each route through htdocs; the
        // plain folder isn't a route.
        assert_eq!(text.matches("Require local").count(), 12, "{text}");
        for route in ["group/nested", "child", "mixed"] {
            assert!(
                text.contains(&format!("^/{}(?:/|$)", regex::escape(route))),
                "{text}"
            );
        }
        assert!(
            !text.contains("^/cycle"),
            "cycles are inspected, not followed"
        );
        assert!(
            text.contains("/htdocs/shoplink\">\n    Require local\n</Directory>"),
            "{text}"
        );
        assert!(
            text.contains("/htdocs/projects/shop\">\n    Require local\n</Directory>"),
            "{text}"
        );
        assert!(!text.contains("/htdocs/plain"), "{text}");

        // An open site gets none.
        restricted.local_only = false;
        let open = sites_conf(&[restricted], &ports, None, &htdocs, false).unwrap();
        assert_eq!(open.matches("Require local").count(), 0, "{open}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn incomplete_htdocs_scans_refuse_instead_of_claiming_local_only() {
        let base =
            std::env::temp_dir().join(format!("xt-route-limit-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&base).unwrap();
        for name in ["one", "two", "three"] {
            std::fs::write(base.join(name), "fixture").unwrap();
        }
        assert!(htdocs_links(&base, 2)
            .unwrap_err()
            .to_string()
            .contains("exceeded 2 entries"));
        assert!(
            htdocs_links(&base.join("one"), 10).is_err(),
            "unreadable directory scan"
        );
        assert!(htdocs_links(&base, 10).unwrap().is_empty());
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Every virtual host marks its answers, so the served check can tell
    /// them from another host's.
    #[test]
    fn each_virtual_host_marks_its_responses_with_its_name() {
        let ports = Ports {
            http: 80,
            https: Some(443),
        };
        let cert = CertFiles {
            crt: "cert.pem".into(),
            key: "key.pem".into(),
        };
        let text = sites_conf(
            &[site("shop.test", true)],
            &ports,
            Some(&cert),
            Path::new(r"D:\xampp\htdocs"),
            false,
        )
        .unwrap();
        let marker = "<IfModule headers_module>\n        Header always set X-Xampp-Toolbox-Site \"shop.test\"\n    </IfModule>";
        assert_eq!(text.matches(marker).count(), 2, "{text}");
    }

    /// A folder a saved site gained after its compatibility path was set
    /// doesn't stop the config from being written again.
    #[test]
    fn a_saved_prefix_that_now_hides_a_folder_doesnt_block_writing_the_config() {
        let base =
            std::env::temp_dir().join(format!("xt-sites-prefix-{:016x}", rand::random::<u64>()));
        let mut saved = site("a.test", false);
        saved.folder = base.join("a");
        saved.path_prefixes = vec!["/dashboard/".into()];
        std::fs::create_dir_all(saved.folder.join("dashboard")).unwrap();
        let ports = Ports {
            http: 80,
            https: None,
        };
        let text = sites_conf(&[saved.clone()], &ports, None, &base.join("htdocs"), false).unwrap();
        assert!(text.contains("Alias \"/dashboard/\""), "{text}");
        assert_eq!(
            super::super::paths::overlapping_prefixes(&["/dashboard/".into()], &saved.folder),
            vec!["/dashboard/".to_string()]
        );
        assert!(
            super::super::paths::validate_prefixes(&saved.path_prefixes, &saved.folder).is_err()
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_site_with_no_access_setting_is_open() {
        let old = r#"{"domain":"a.test","folder":"D:\\xampp\\htdocs\\a","https":false,
            "added_at":"2026-01-01T00:00:00Z"}"#;
        let site: Site = serde_json::from_str(old).unwrap();
        assert!(!site.local_only);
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
    fn local_authorization_is_merged_after_project_htaccess_grants() {
        let htdocs = std::env::temp_dir().join(format!("xt-conf-{:016x}", rand::random::<u64>()));
        let mut restricted = site("shop.test", true);
        restricted.folder = htdocs.join("shop");
        restricted.local_only = true;
        let ports = Ports {
            http: 80,
            https: Some(443),
        };
        let text = sites_conf(
            &[restricted],
            &ports,
            Some(&CertFiles {
                crt: "cert.pem".into(),
                key: "key.pem".into(),
            }),
            &htdocs,
            false,
        )
        .unwrap();
        assert_eq!(
            text.matches("<Location \"/\">\n        AuthMerging And\n        Require local")
                .count(),
            2
        );
        assert!(
            text.contains(
                "<LocationMatch \"(?i)^/shop(?:/|$)\">\n    AuthMerging And\n    Require local"
            ),
            "{text}"
        );
        assert_eq!(
            text.matches("AllowOverride All").count(),
            2,
            "project denials must still work"
        );
        for path in [
            r"D:\xampp\htdocs\site [old]",
            r"D:\projects\site]",
            r"D:\projects\site[",
        ] {
            assert!(apache_quoted_path(path)
                .unwrap_err()
                .to_string()
                .contains("wildcard"));
        }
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
