//! Local domains: serve a folder at a name of its own, such as
//! `https://mysite.test/` for `htdocs\mysite`. See docs/LOCAL_DOMAINS_PLAN.md.
//!
//! Adding a site writes its virtual hosts to a config file this app owns
//! (`conf`), includes that file from `httpd.conf`, and maps the name to
//! this computer in the hosts file (`hosts`). With HTTPS, Local HTTPS first
//! issues a certificate that also covers the name. Then `httpd -t`, an
//! Apache restart, and checks that Apache maps the name to the folder and
//! answers for it. Any failure puts all three files back.

pub mod conf;
pub mod hosts;
pub mod paths;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::local_https::{self, apache_conf, TrustScope};
use crate::php_update::test_instance::InstanceApache;
pub use conf::Site;

pub const STATE_FILE: &str = "local-sites.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SitesState {
    pub xampp_root: PathBuf,
    pub sites: Vec<Site>,
}

pub fn load_state(work_root: &Path) -> Option<SitesState> {
    checked_state(work_root).ok().flatten()
}

pub fn checked_state(work_root: &Path) -> Result<Option<SitesState>> {
    let path = work_root.join(STATE_FILE);
    let Some(mut value) = crate::safety_io::read_optional_json::<serde_json::Value>(&path)? else {
        return Ok(None);
    };
    migrate_legacy_access(&mut value);
    serde_json::from_value(value)
        .map(Some)
        .map_err(|e| MigrateError::Other(format!("{}: {e}", path.display())))
}

/// Older saved sites have no `local_only` field. Keep the access each had:
/// a state written by a build with the short-lived `lan` option maps to its
/// opposite; one from before any option existed was open to the network
/// inside `htdocs` and this-computer-only outside it. An upgrade must not
/// change who can reach a site.
fn migrate_legacy_access(state: &mut serde_json::Value) {
    // Without the install folder a site can't be placed inside or outside
    // htdocs, so it is restricted: wrongly closing a site is recoverable,
    // wrongly opening one is not.
    let htdocs = state
        .get("xampp_root")
        .and_then(|r| r.as_str())
        .map(|r| Path::new(r).join("htdocs"));
    let Some(sites) = state.get_mut("sites").and_then(|s| s.as_array_mut()) else {
        return;
    };
    for site in sites {
        let Some(map) = site.as_object_mut() else {
            continue;
        };
        if map.contains_key("local_only") {
            continue;
        }
        let local_only = match map.get("lan").and_then(|l| l.as_bool()) {
            Some(lan) => !lan,
            None => !htdocs.as_deref().is_some_and(|htdocs| {
                map.get("folder").and_then(|f| f.as_str()).is_some_and(|f| {
                    crate::services::path_is_strictly_under_root(Path::new(f), htdocs)
                        .unwrap_or(false)
                })
            }),
        };
        map.insert("local_only".into(), serde_json::Value::Bool(local_only));
    }
}

/// The XAMPP folder local domains apply to: settings/discovery, checked against
/// `local-sites.json` so a stale work-root state cannot target another install.
pub fn resolve_install_root(work_root: &Path, configured: Option<&Path>) -> Result<PathBuf> {
    let root = local_https::resolve_root(configured)?;
    if let Some(state) = checked_state(work_root)? {
        let recorded = crate::safety_io::normalized(&state.xampp_root).ok();
        let current = crate::safety_io::normalized(&root).ok();
        if recorded != current {
            return Err(MigrateError::GateBlocked(format!(
                "Local domains in this work folder were set up for {} but settings now point at {}. \
                 Remove those sites from the old install, or use a different work folder, before continuing.",
                state.xampp_root.display(),
                root.display()
            )));
        }
    }
    local_https::reject_stale_work_root_install(work_root, &root, "Local HTTPS")?;
    Ok(root)
}

fn save_state(work_root: &Path, state: &SitesState) -> Result<()> {
    std::fs::create_dir_all(work_root)?;
    crate::safety_io::atomic_write(
        &work_root.join(STATE_FILE),
        &serde_json::to_vec_pretty(state)?,
    )?;
    Ok(())
}

fn sites_for(work_root: &Path, root: &Path) -> Vec<Site> {
    load_state(work_root)
        .filter(|s| {
            crate::safety_io::normalized(&s.xampp_root).ok()
                == crate::safety_io::normalized(root).ok()
        })
        .map(|s| s.sites)
        .unwrap_or_default()
}

fn conf_file(root: &Path, rel: &str) -> PathBuf {
    root.join("apache").join("conf").join(rel)
}

/// A full upgrade's preview starts from the new XAMPP's own `httpd.conf`.
/// Puts the sites file and its include back when production serves local
/// domains, so they keep working after the swap (their folders and the
/// certificate paths are production paths, which the preview takes over).
/// Returns what was carried, relative to the install.
pub fn carry_into_preview(production: &Path, preview: &Path) -> Result<Vec<String>> {
    let from = conf_file(production, conf::SITES_CONF);
    let included = local_https::read_conf(production, "httpd.conf")?.is_some_and(|t| {
        t.lines()
            .any(|l| l.trim().eq_ignore_ascii_case(conf::INCLUDE_LINE))
    });
    if !included || !from.is_file() {
        return Ok(Vec::new());
    }
    let httpd_conf = conf_file(preview, "httpd.conf");
    let text = std::fs::read_to_string(&httpd_conf)?;
    let to = conf_file(preview, conf::SITES_CONF);
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(&from, &to)?;
    crate::safety_io::atomic_write(&httpd_conf, conf::with_include(&text, true).as_bytes())?;
    Ok(vec![
        format!("apache/conf/{}", conf::SITES_CONF),
        "apache/conf/httpd.conf (include)".into(),
    ])
}

fn ports(root: &Path) -> Result<conf::Ports> {
    let http = local_https::read_conf(root, "httpd.conf")?
        .and_then(|t| conf::http_port(&t))
        .ok_or_else(|| MigrateError::GateBlocked("httpd.conf has no active Listen line".into()))?;
    let https = local_https::read_conf(root, "extra/httpd-ssl.conf")?
        .and_then(|t| apache_conf::https_port(&t));
    Ok(conf::Ports {
        http,
        https: if local_https::blockers(root).is_empty() {
            https
        } else {
            None
        },
    })
}

fn url(scheme: &str, domain: &str, port: u16) -> String {
    match (scheme, port) {
        ("http", 80) | ("https", 443) => format!("{scheme}://{domain}/"),
        _ => format!("{scheme}://{domain}:{port}/"),
    }
}

/// Stock XAMPP serves `htdocs` to the network and nothing else, so a site
/// outside it is this-computer-only unless the operator opens it.
pub fn default_local_only(root: &Path, folder: &Path) -> bool {
    !folder_under_htdocs(root, folder).unwrap_or(false)
}

fn folder_under_htdocs(root: &Path, folder: &Path) -> Result<bool> {
    crate::services::path_is_strictly_under_root(folder, &root.join("htdocs"))
}

/// `child` is strictly below `parent` as written, without following links.
/// A path with `..` in it never counts.
fn lexically_under(child: &Path, parent: &Path) -> bool {
    let parts = |p: &Path| -> Option<Vec<String>> {
        let absolute = std::path::absolute(p).ok()?;
        let mut out = Vec::new();
        for c in absolute.components() {
            match c {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => return None,
                other => out.push(other.as_os_str().to_string_lossy().to_lowercase()),
            }
        }
        Some(out)
    };
    match (parts(child), parts(parent)) {
        (Some(c), Some(p)) => c.len() > p.len() && c.starts_with(&p),
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SiteStatus {
    #[serde(flatten)]
    pub site: Site,
    pub folder_exists: bool,
    pub http_url: String,
    pub https_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SitesStatus {
    pub xampp_root: Option<PathBuf>,
    pub error: Option<String>,
    pub test_instance: bool,
    pub http_port: Option<u16>,
    pub https_port: Option<u16>,
    /// Why a site can't have HTTPS here (from Local HTTPS); empty if it can.
    pub https_blockers: Vec<String>,
    /// Local HTTPS has made a certificate (adding an HTTPS site renews it).
    pub certificate_set_up: bool,
    pub sites: Vec<SiteStatus>,
    /// `htdocs`'s subfolders, to choose from.
    pub htdocs_folders: Vec<PathBuf>,
    pub hosts_file: PathBuf,
    /// Set when sites are recorded but Apache's config no longer has them
    /// (a full upgrade or its rollback replaced it).
    pub out_of_date: Option<String>,
    pub configuration_recovery_pending: bool,
}

/// Reads only.
pub fn status(xampp_root: Option<&Path>, work_root: &Path) -> SitesStatus {
    let mut s = SitesStatus {
        xampp_root: None,
        error: None,
        test_instance: false,
        http_port: None,
        https_port: None,
        https_blockers: Vec::new(),
        certificate_set_up: local_https::load_state(work_root).is_some(),
        sites: Vec::new(),
        htdocs_folders: Vec::new(),
        hosts_file: hosts::system_path(),
        out_of_date: None,
        configuration_recovery_pending: crate::local_config::pending(work_root),
    };
    let root = match local_https::resolve_root(xampp_root) {
        Ok(r) => r,
        Err(e) => {
            s.error = Some(e.to_string());
            return s;
        }
    };
    s.test_instance = InstanceApache::for_root(&root).is_some();
    s.https_blockers = local_https::blockers(&root);
    // A damaged HTTPS record reads as "no certificate yet" through
    // `load_state`; HTTPS for a site can't be offered until it is fixed.
    if let Err(e) = local_https::checked_state(work_root) {
        s.https_blockers.push(e.to_string());
    }
    if let Ok(p) = ports(&root) {
        s.http_port = Some(p.http);
        s.https_port = p.https;
    }
    s.sites = sites_for(work_root, &root)
        .into_iter()
        .map(|site| SiteStatus {
            folder_exists: site.folder.is_dir(),
            http_url: url("http", &site.domain, s.http_port.unwrap_or(80)),
            https_url: site
                .https
                .then(|| url("https", &site.domain, s.https_port.unwrap_or(443))),
            site,
        })
        .collect();
    s.out_of_date = config_out_of_date(&root, !s.sites.is_empty());
    if crate::local_config::pending(work_root) {
        s.out_of_date = Some("A local configuration change was interrupted. Retry Add or Remove to restore the saved settings, then reload this page.".into());
    }
    if let Ok(entries) = std::fs::read_dir(root.join("htdocs")) {
        let mut folders: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .filter(|p| {
                let n = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                !matches!(
                    n.as_str(),
                    "dashboard" | "img" | "webalizer" | "xampp" | "forbidden" | "restricted"
                )
            })
            .collect();
        folders.sort();
        s.htdocs_folders = folders;
    }
    s.xampp_root = Some(root);
    s
}

/// Why recorded sites aren't in Apache's config any more, if they aren't.
fn config_out_of_date(root: &Path, has_sites: bool) -> Option<String> {
    if !has_sites {
        return None;
    }
    let included = std::fs::read_to_string(conf_file(root, "httpd.conf")).is_ok_and(|t| {
        t.lines()
            .any(|l| l.trim().eq_ignore_ascii_case(conf::INCLUDE_LINE))
    });
    if included && conf_file(root, conf::SITES_CONF).is_file() {
        return None;
    }
    Some(
        "Apache's configuration no longer has these local domains (a full upgrade, or rolling one back, \
         replaced it), so they aren't served. Remove each one and add it again to write it back; for an \
         HTTPS site, set up Local HTTPS again first."
            .into(),
    )
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Blocker,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub level: Level,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SiteCheck {
    pub domain: String,
    pub folder: PathBuf,
    pub http_url: String,
    pub https_url: Option<String>,
    pub findings: Vec<Finding>,
    /// No blockers.
    pub ok: bool,
    pub path_prefixes: Vec<String>,
    pub path_suggestions: Vec<paths::PathSuggestion>,
    pub path_scan_note: String,
    /// The network setting a new site gets unless the operator changes it:
    /// this computer only for any folder whose real location is outside
    /// `htdocs` (a link under `htdocs` included), as `default_local_only`.
    pub default_local_only: bool,
}

/// What adding the site would mean, and what stands in its way. Reads only.
/// XAMPP's own program, configuration and data folders (keys, passwords in
/// `config.inc.php`, database files, sessions) and the work folder's
/// backups. Serving one of them, or a folder holding one, would publish it.
const PROTECTED_DIRS: &[&str] = &[
    "apache",
    "mysql",
    "php",
    "phpMyAdmin",
    "tmp",
    "sendmail",
    "mailoutput",
    "perl",
    "FileZillaFTP",
    "MercuryMail",
    "tomcat",
    "install",
];

/// Why `folder` (outside htdocs) can't be a site, if it can't. Any overlap
/// counts: the folder itself, one inside it, or one that contains it. A
/// folder whose overlap can't be decided is refused too.
fn protected_folder_reason(root: &Path, work_root: &Path, folder: &Path) -> Option<String> {
    let overlaps =
        |protected: &Path| crate::safety_io::paths_must_not_overlap(folder, protected).is_err();
    let refuse = |what: String| {
        Some(format!(
            "{} can't be a site: it is or contains {what}, which Apache would publish (keys, passwords or database files). \
             Pick a project folder of its own.",
            folder.display()
        ))
    };
    if crate::services::path_is_strictly_under_root(root, folder).unwrap_or(true) {
        return refuse(format!("the XAMPP folder {}", root.display()));
    }
    for name in PROTECTED_DIRS {
        let dir = root.join(name);
        if overlaps(&dir) {
            return refuse(format!("XAMPP's {name} folder"));
        }
    }
    if overlaps(work_root) {
        return refuse(format!("the work folder {}", work_root.display()));
    }
    None
}

pub fn check(
    xampp_root: Option<&Path>,
    work_root: &Path,
    domain: &str,
    folder: &Path,
    https: bool,
    hosts_file: Option<&Path>,
    allow_outside_htdocs: bool,
) -> Result<SiteCheck> {
    check_configuration(
        xampp_root,
        work_root,
        domain,
        folder,
        https,
        hosts_file,
        allow_outside_htdocs,
        None,
        &[],
    )
}

#[allow(clippy::too_many_arguments)]
pub fn check_configuration(
    xampp_root: Option<&Path>,
    work_root: &Path,
    domain: &str,
    folder: &Path,
    https: bool,
    hosts_file: Option<&Path>,
    allow_outside_htdocs: bool,
    replacing_domain: Option<&str>,
    path_prefixes: &[String],
) -> Result<SiteCheck> {
    let root = resolve_install_root(work_root, xampp_root)?;
    checked_state(work_root)?;
    local_https::checked_state(work_root)?;
    let ports = ports(&root)?;
    let mut findings = Vec::new();
    let mut add = |level, message: String| findings.push(Finding { level, message });

    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let replacing_domain =
        replacing_domain.map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase());
    let recorded = sites_for(work_root, &root);
    if let Some(original) = &replacing_domain {
        if !recorded.iter().any(|site| &site.domain == original) {
            add(Level::Blocker, format!("{original} is no longer one of this app's local domains. Reload the list before editing."));
        }
    }
    let cleaned = local_https::clean_names(std::slice::from_ref(&domain));
    match &cleaned {
        Err(e) => add(Level::Blocker, e.to_string()),
        Ok(_) if domain.parse::<std::net::IpAddr>().is_ok() || domain.starts_with("*.") => add(
            Level::Blocker,
            "Use a name like mysite.test, not an address or a wildcard.".into(),
        ),
        Ok(_) if domain == "localhost" || !domain.contains('.') => add(
            Level::Blocker,
            "Use a name with a dot in it, such as mysite.test.".into(),
        ),
        Ok(_) => {}
    }
    for site in &recorded {
        if site.domain == domain && replacing_domain.as_deref() != Some(&site.domain) {
            add(
                Level::Blocker,
                format!("{domain} is already set up, for {}.", site.folder.display()),
            );
        }
    }
    for rel in apache_conf::SSL_CONFIGS {
        let text = match local_https::read_conf(&root, rel) {
            Ok(text) => text,
            Err(e) => {
                add(Level::Blocker, e.to_string());
                None
            }
        };
        if let Some(text) = text {
            for v in apache_conf::vhosts(rel, &text) {
                if v.names()
                    .iter()
                    .any(|n| apache_conf::covers(std::slice::from_ref(n), &domain))
                {
                    add(
                        Level::Blocker,
                        format!(
                            "Apache already has a site for {domain} ({rel}, line {}).",
                            v.line
                        ),
                    );
                }
            }
        }
    }
    // Supported names can only mean this computer or a private network:
    // a real website's name would be hijacked locally, and names under
    // HSTS-preloaded TLDs (.dev, .app, ...) won't open over HTTP at all.
    if !apache_conf::is_local_name(&domain) {
        add(
            Level::Blocker,
            format!(
                "{domain} isn't a local-only name: it could be a real website's (and .dev, .app or .page names \
                 only open over HTTPS in browsers). Use a name ending in .test or .localhost."
            ),
        );
    } else if domain.ends_with(".local") {
        add(
            Level::Warning,
            "Windows uses .local to find devices on the network, which can make these names slow to open. \
             .test avoids that."
                .into(),
        );
    }
    let hosts_path = hosts_file
        .map(Path::to_path_buf)
        .unwrap_or_else(hosts::system_path);
    if let Err(e) = hosts::ensure_writable(&hosts_path) {
        add(Level::Blocker, e.to_string());
    }
    match hosts::read_hosts(&hosts_path) {
        Ok((text, _)) => {
            // The same predicate the actual edit uses, before anything (the
            // certificate, Apache) changes: a line of the user's own, or
            // another install's, for this name would make the edit refuse.
            // Reusing the edited site's own mapping is allowed. The owner-
            // aware write preview below still refuses every external duplicate.
            let existing = if replacing_domain.as_deref() == Some(domain.as_str()) {
                None
            } else {
                hosts::existing_entry(&text, &domain)
            };
            if let Some(line) = existing {
                add(
                    Level::Blocker,
                    format!("The hosts file already has \"{line}\". Remove that line (or the site that owns it) first; nothing was changed."),
                );
            } else {
                let legacy: Vec<String> = sites_for(work_root, &root)
                    .iter()
                    .map(|s| s.domain.clone())
                    .collect();
                if let Err(e) =
                    hosts::with_owned_domains(&text, &root, std::slice::from_ref(&domain), &legacy)
                {
                    add(Level::Blocker, e.to_string());
                }
            }
        }
        Err(e) => add(Level::Blocker, e.to_string()),
    }

    if !folder.is_dir() {
        add(
            Level::Blocker,
            format!("{} isn't a folder.", folder.display()),
        );
    } else {
        match folder_under_htdocs(&root, folder) {
            Ok(true) => {}
            // A junction or link under htdocs to a project kept elsewhere
            // (HTTPS #10): supported when the target isn't one of XAMPP's
            // own folders or the work folder. Its network default is this
            // computer only, as for any folder outside htdocs.
            Ok(false) if lexically_under(folder, &root.join("htdocs")) => {
                if let Some(reason) = protected_folder_reason(&root, work_root, folder) {
                    add(Level::Blocker, reason);
                } else {
                    let target = crate::safety_io::normalized(folder).map(|p| p.display().to_string()).unwrap_or_default();
                    add(
                        Level::Warning,
                        format!(
                            "{} is a link to {target}. Apache serves that folder's files for this name. Unless you let \
                             other devices open it, only this computer can, at this name and at its htdocs address. \
                             Moving or retargeting the link changes what the site serves.",
                            folder.display()
                        ),
                    );
                }
            }
            Ok(false) if allow_outside_htdocs => {
                if let Some(reason) = protected_folder_reason(&root, work_root, folder) {
                    add(Level::Blocker, reason);
                } else if !crate::services::path_is_strictly_under_root(folder, &root)? {
                    add(
                        Level::Blocker,
                        format!(
                            "{} isn't under {}. Local domains can only serve folders inside this XAMPP install.",
                            folder.display(),
                            root.display()
                        ),
                    );
                } else {
                    add(
                        Level::Warning,
                        format!(
                            "Apache will serve {} to this computer only. Prefer a folder under {} when you can.",
                            folder.display(),
                            root.join("htdocs").display()
                        ),
                    );
                }
            }
            Ok(false) => add(
                Level::Blocker,
                format!(
                    "{} isn't under {}. Pick a folder inside htdocs, or confirm you want a folder outside it.",
                    folder.display(),
                    root.join("htdocs").display()
                ),
            ),
            Err(e) => add(Level::Blocker, e.to_string()),
        }
    }
    if https && ports.https.is_some() {
        // The names add() would put on the certificate.
        let mut names: Vec<String> = local_https::load_state(work_root)
            .map(|s| s.names)
            .unwrap_or_else(|| {
                local_https::DEFAULT_NAMES
                    .iter()
                    .map(|n| n.to_string())
                    .collect()
            });
        for name in sites_for(work_root, &root)
            .into_iter()
            .filter(|s| s.https)
            .map(|s| s.domain)
            .chain([domain.clone()])
        {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        if let Some(reason) = local_https::certificate_blocker(&root, &names) {
            add(Level::Blocker, reason);
        }
    }
    let scheme = if https { "https" } else { "http" };
    let site_url = url(
        scheme,
        &domain,
        if https {
            ports.https.unwrap_or(443)
        } else {
            ports.http
        },
    );
    if https && ports.https.is_none() {
        let why = local_https::blockers(&root).join(" ");
        add(
            Level::Blocker,
            format!("This XAMPP can't serve HTTPS yet. {why}"),
        );
    }
    if folder.join("wp-config.php").is_file() {
        let old = folder
            .strip_prefix(root.join("htdocs"))
            .ok()
            .map(|rel| {
                format!(
                    "http://localhost/{}",
                    rel.display().to_string().replace('\\', "/")
                )
            })
            .unwrap_or_else(|| "<its current address>".into());
        let new = site_url.trim_end_matches('/');
        add(
            Level::Warning,
            format!(
                "This is a WordPress site. WordPress keeps its address in the database, so it will keep sending \
                 visitors to {old} until that's changed. With WP-CLI, in the site's folder: \
                 wp option update home '{new}' && wp option update siteurl '{new}', then \
                 wp search-replace '{old}' '{new}' --skip-columns=guid (back up the database first)."
            ),
        );
    }
    if let Ok(htaccess) = std::fs::read_to_string(folder.join(".htaccess")) {
        if let Some(base) = htaccess
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with('#'))
            .find_map(|l| l.strip_prefix("RewriteBase").map(str::trim))
            .filter(|b| *b != "/")
        {
            add(
                Level::Warning,
                format!("Its .htaccess has RewriteBase {base}. On its own domain the site is at /, so that should become RewriteBase /."),
            );
        }
    }
    add(
        Level::Info,
        format!(
            "{} stays available at its current address too.",
            folder.display()
        ),
    );
    let path_prefixes = match paths::validate_prefixes(path_prefixes, folder) {
        Ok(prefixes) => prefixes,
        Err(e) => {
            add(Level::Blocker, e.to_string());
            Vec::new()
        }
    };
    // Saved sites whose compatibility path now sits on a real folder (one
    // the site gained since). Not a blocker for this site: the old path
    // keeps working, but it hides that folder.
    for saved in sites_for(work_root, &root) {
        if replacing_domain
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(&saved.domain))
        {
            continue;
        }
        let Ok(prefixes) = paths::validate_prefix_syntax(&saved.path_prefixes) else {
            continue;
        };
        let hidden = paths::overlapping_prefixes(&prefixes, &saved.folder);
        if !hidden.is_empty() {
            add(
                Level::Warning,
                format!(
                    "{}'s compatibility path {} now hides a folder of the same name in {}. Edit {} to remove \
                     the path if you want that folder served.",
                    saved.domain,
                    hidden.join(", "),
                    saved.folder.display(),
                    saved.domain
                ),
            );
        }
    }
    let scan_allowed = !findings.iter().any(|f| matches!(f.level, Level::Blocker));
    let (path_suggestions, path_scan_note) = if scan_allowed {
        paths::scan(folder)
    } else {
        (
            Vec::new(),
            "Path inspection waits until the folder and domain checks pass.".into(),
        )
    };
    let ok = !findings.iter().any(|f| matches!(f.level, Level::Blocker));
    Ok(SiteCheck {
        default_local_only: default_local_only(&root, folder),
        http_url: url("http", &domain, ports.http),
        https_url: https.then(|| site_url.clone()),
        domain,
        folder: folder.to_path_buf(),
        findings,
        ok,
        path_prefixes,
        path_suggestions,
        path_scan_note,
    })
}

pub struct AddOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub domain: String,
    pub folder: PathBuf,
    pub https: bool,
    /// `Some(true)`: serve the site to this computer only. `Some(false)`:
    /// open it to the network. `None`: like stock XAMPP, open inside `htdocs`
    /// and this computer only for any folder outside it (see `default_local_only`).
    pub local_only: Option<bool>,
    /// For the certificate, when Local HTTPS hasn't made one yet.
    pub scope: TrustScope,
    pub allow_production_writes: bool,
    /// Allow `folder` outside `htdocs` (still under the same XAMPP install).
    pub allow_outside_htdocs: bool,
    /// Another hosts file (tests); the system one needs administrator rights.
    pub hosts_file: Option<PathBuf>,
    pub skip_trust: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AddReport {
    pub site: Site,
    pub url: String,
    pub http_url: String,
    pub warnings: Vec<String>,
    /// Set when the certificate was (re)issued to cover the name.
    pub certificate: Option<local_https::ApplyReport>,
    pub hosts_file: PathBuf,
}

/// Another hosts file only for a test instance: a real install's change
/// must be recoverable by the app (and its launch recovery), which uses the
/// system hosts file.
fn hosts_path(root: &Path, given: Option<&Path>) -> Result<PathBuf> {
    match given {
        Some(_) if InstanceApache::for_root(root).is_none() => Err(MigrateError::GateBlocked(
            "a different hosts file can only be used with a test instance; a real install uses the system hosts file. Nothing was changed".into(),
        )),
        Some(p) => Ok(p.to_path_buf()),
        None => {
            crate::elevation::require_elevated("Changing the hosts file")?;
            Ok(hosts::system_path())
        }
    }
}

pub fn add(opts: AddOptions) -> Result<AddReport> {
    save(opts, None, Vec::new())
}

/// Add or replace one owned site in a single durable configuration transaction.
/// Never remove the old site in a separate operation before installing its replacement.
pub fn save(
    opts: AddOptions,
    replacing_domain: Option<String>,
    path_prefixes: Vec<String>,
) -> Result<AddReport> {
    let work_root = opts.work_root;
    // The work folder's records name the install they were made for: sites
    // recorded for another install would silently drop out of the list this
    // writes back.
    let root = resolve_install_root(work_root, opts.xampp_root)?;
    crate::safety_io::separate(&root, work_root)?;
    let hosts_file = hosts_path(&root, opts.hosts_file.as_deref())?;
    let control = crate::php_update::switch::apache_control_for(
        &root,
        opts.allow_production_writes,
        "Adding a local domain",
    )?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(work_root)?;
    let _hosts = crate::safety_io::operation_lock(&hosts_file)?;
    crate::local_config::recover(&root, work_root, &hosts_file, control.as_ref())?;
    let checked = check_configuration(
        Some(&root),
        work_root,
        &opts.domain,
        &opts.folder,
        opts.https,
        opts.hosts_file.as_deref(),
        opts.allow_outside_htdocs,
        replacing_domain.as_deref(),
        &path_prefixes,
    )?;
    let blockers: Vec<&str> = checked
        .findings
        .iter()
        .filter(|f| matches!(f.level, Level::Blocker))
        .map(|f| f.message.as_str())
        .collect();
    if !blockers.is_empty() {
        return Err(MigrateError::GateBlocked(blockers.join(" ")));
    }
    crate::component_swap::ensure_no_full_upgrade_open_for(work_root, "adding a local domain")?;
    crate::install_registry::claim(
        &root,
        work_root,
        crate::install_registry::Scope::LocalConfig,
    )?;
    let site = Site {
        domain: checked.domain.clone(),
        folder: opts.folder.clone(),
        https: opts.https,
        path_prefixes: checked.path_prefixes.clone(),
        local_only: opts
            .local_only
            .unwrap_or_else(|| default_local_only(&root, &opts.folder)),
        added_at: chrono::Utc::now(),
    };
    let mut sites = sites_for(work_root, &root);
    let mut site = site;
    if let Some(original) = &replacing_domain {
        let index = sites
            .iter()
            .position(|s| {
                s.domain
                    .eq_ignore_ascii_case(original.trim().trim_end_matches('.'))
            })
            .ok_or_else(|| {
                MigrateError::GateBlocked(
                    "The site being edited no longer exists. Reload Local domains.".into(),
                )
            })?;
        site.added_at = sites[index].added_at;
        sites[index] = site.clone();
    } else {
        sites.push(site.clone());
    }

    let mut certificate =
        apply_site_configuration(&opts, &root, &hosts_file, control.as_ref(), &site, sites)?;
    if let Some(report) = certificate.as_mut().filter(|_| !opts.skip_trust) {
        match local_https::trust_reporting_cleanup(work_root, report.scope) {
            Ok((state, cleanup)) => {
                report.trusted = state.trusted;
                report.previous_removed = state.retired_authorities.is_empty();
                report.old_authority_error = cleanup;
            }
            Err(e) => {
                report.trust_error = Some(e.to_string());
                report.trusted = local_https::load_state(work_root).is_some_and(|s| s.trusted);
            }
        }
    }
    let ports = ports(&root)?;
    let mut warnings: Vec<String> = checked
        .findings
        .iter()
        .filter(|f| matches!(f.level, Level::Warning))
        .map(|f| f.message.clone())
        .collect();
    // Apache was checked with the name pinned to 127.0.0.1; whether the
    // browser finds it depends on Windows reading the hosts file we wrote
    // (HTTPS #9). Only for the system hosts file a real install uses.
    if opts.hosts_file.is_none() {
        crate::jobs::report_progress(&format!("Checking that Windows finds {}", site.domain));
        flush_dns_cache();
        warnings.extend(resolution_warning(
            &site.domain,
            &hosts_file,
            resolve(&site.domain),
        ));
    }
    Ok(AddReport {
        url: checked
            .https_url
            .clone()
            .unwrap_or_else(|| checked.http_url.clone()),
        http_url: url("http", &site.domain, ports.http),
        warnings,
        site,
        certificate,
        hosts_file,
    })
}

// Called only after ownership, locks and fresh input checks. One snapshot covers
// certificate renewal, hosts, Apache configuration and the replacement site record.
fn apply_site_configuration(
    opts: &AddOptions,
    root: &Path,
    hosts_file: &Path,
    control: &dyn crate::php_update::test_instance::ApacheControl,
    site: &Site,
    sites: Vec<Site>,
) -> Result<Option<local_https::ApplyReport>> {
    let work_root = opts.work_root;
    let previous_https = local_https::load_state(work_root);
    let transaction =
        crate::local_config::Transaction::begin(root, work_root, hosts_file, control)?;
    let result = (|| -> Result<Option<local_https::ApplyReport>> {
        let certificate = if opts.https {
            crate::jobs::report_progress("Adding the name to the HTTPS certificate");
            let mut names: Vec<String> = previous_https
                .as_ref()
                .map(|s| s.names.clone())
                .unwrap_or_else(|| {
                    local_https::DEFAULT_NAMES
                        .iter()
                        .map(|n| n.to_string())
                        .collect()
                });
            for s in sites.iter().filter(|s| s.https) {
                if !names.contains(&s.domain) {
                    names.push(s.domain.clone());
                }
            }
            Some(local_https::apply(local_https::ApplyOptions {
                xampp_root: Some(root),
                work_root,
                names,
                scope: previous_https
                    .as_ref()
                    .map(|p| p.scope)
                    .unwrap_or(opts.scope),
                allow_production_writes: opts.allow_production_writes,
                skip_trust: opts.skip_trust,
                verify_served: false,
            })?)
        } else {
            None
        };

        let authority = local_https::load_state(work_root)
            .map(|s| s.authority())
            .transpose()?;
        write_and_restart(
            work_root,
            root,
            &sites,
            hosts_file,
            control,
            Some(site),
            authority,
        )?;
        save_state(
            work_root,
            &SitesState {
                xampp_root: root.to_path_buf(),
                sites,
            },
        )?;
        transaction.commit()?;
        Ok(certificate)
    })();
    match result {
        Ok(certificate) => Ok(certificate),
        Err(error) => Err(crate::local_config::failed_change(
            error,
            transaction.rollback(control),
        )),
    }
}

/// Clears Windows' DNS cache so a negative answer cached before the hosts
/// change doesn't hide the new name. Best effort.
fn flush_dns_cache() {
    let _ = crate::platform::command("ipconfig.exe")
        .arg("/flushdns")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// The addresses Windows' resolver (hosts file included) gives `domain`.
fn resolve(domain: &str) -> std::io::Result<Vec<std::net::IpAddr>> {
    use std::net::ToSocketAddrs;
    Ok((domain, 80).to_socket_addrs()?.map(|a| a.ip()).collect())
}

/// A warning unless the name resolves only to this computer.
fn resolution_warning(
    domain: &str,
    hosts_file: &Path,
    resolved: std::io::Result<Vec<std::net::IpAddr>>,
) -> Option<String> {
    let fix = format!(
        "Check that {} has the entry (security software can block hosts changes), that Windows reads that file \
         (a changed DataBasePath registry setting, a VPN or a proxy can bypass it), then run `ipconfig /flushdns` \
         and restart the browser",
        hosts_file.display()
    );
    match resolved {
        Err(e) => Some(format!("The site was added, but Windows doesn't find {domain} yet ({e}). {fix}.")),
        Ok(ips) if ips.is_empty() => Some(format!("The site was added, but Windows doesn't find {domain} yet. {fix}.")),
        Ok(ips) if ips.iter().all(|ip| ip.is_loopback()) => None,
        Ok(ips) => Some(format!(
            "The site was added, but Windows resolves {domain} to {}, not this computer, so the browser won't reach \
             this site. {fix}.",
            ips.iter().map(|ip| ip.to_string()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// Writes the sites file, the include and the hosts block for `sites`,
/// tests and restarts Apache, and (for `added`) checks Apache answers for
/// it. Any failure puts the three files back and restarts Apache.
fn write_and_restart(
    work_root: &Path,
    root: &Path,
    sites: &[Site],
    hosts_file: &Path,
    control: &dyn crate::php_update::test_instance::ApacheControl,
    added: Option<&Site>,
    authority: Option<Vec<u8>>,
) -> Result<()> {
    let ports = ports(root)?;
    let httpd_conf = conf_file(root, "httpd.conf");
    let sites_conf = conf_file(root, conf::SITES_CONF);
    let result = (|| -> Result<()> {
        // The slow part first: `httpd -S` runs as its own process. Nothing
        // slow may sit between reading the hosts file and writing it back,
        // or an edit another program (Docker Desktop, a VPN client) makes
        // in between is overwritten (pass 30 L6).
        let sites_text = if sites.is_empty() {
            None
        } else {
            let vhosts_text =
                local_https::read_conf(root, "extra/httpd-vhosts.conf")?.unwrap_or_default();
            let default = !other_vhost_on(root, &vhosts_text, ports.http);
            let (crt, key) = local_https::certificate_files(root);
            let cert = conf::CertFiles { crt, key };
            Some(conf::sites_conf(
                sites,
                &ports,
                Some(&cert),
                &root.join("htdocs"),
                default,
            )?)
        };
        // Before anything is written, so a damaged hosts file changes nothing.
        let domains: Vec<String> = sites.iter().map(|s| s.domain.clone()).collect();
        let legacy: Vec<String> = sites_for(work_root, root)
            .iter()
            .map(|s| s.domain.clone())
            .collect();
        let (hosts_text, _) = hosts::read_hosts(hosts_file)?;
        hosts::with_owned_domains(&hosts_text, root, &domains, &legacy)?;
        let httpd_text = std::fs::read_to_string(&httpd_conf)?;
        match &sites_text {
            None => match std::fs::remove_file(&sites_conf) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                result => result?,
            },
            Some(text) => crate::safety_io::atomic_write(&sites_conf, text.as_bytes())?,
        }
        crate::safety_io::atomic_write(
            &httpd_conf,
            conf::with_include(&httpd_text, !sites.is_empty()).as_bytes(),
        )?;
        // Read again and rebuilt from what is there now, right before writing.
        let (hosts_text, hosts_encoding) = hosts::read_hosts(hosts_file)?;
        let new_hosts = hosts::with_owned_domains(&hosts_text, root, &domains, &legacy)?;
        hosts::write_hosts(hosts_file, &new_hosts, hosts_encoding)?;

        crate::jobs::report_progress("Checking Apache's configuration");
        control.config_test()?;
        crate::jobs::report_progress(&format!("Restarting {}", control.describe()));
        control.stop()?;
        control.start()?;
        if let Some(site) = added {
            crate::jobs::report_progress(&format!("Checking Apache answers for {}", site.domain));
            check_served(root, site, &ports, authority.clone())?;
        }
        Ok(())
    })();
    result
}

/// Whether a virtual host that isn't this app's already answers on `port`,
/// so it, not our `localhost` entry, must stay the default there. Asks
/// Apache (`httpd -S`), which sees every included file and ignores a commented
/// `Include`; if that can't be run, falls back to reading `httpd-vhosts.conf`.
fn other_vhost_on(root: &Path, vhosts_text: &str, port: u16) -> bool {
    let httpd = root.join("apache").join("bin").join("httpd.exe");
    let path = InstanceApache::for_root(root).map(|i| i.path_env());
    match crate::php_update::test_instance::vhost_map(&httpd, root, path) {
        Ok(map) => vhost_map_has_other_on(&map, port),
        Err(_) => conf::has_vhost_on(vhosts_text, port),
    }
}

fn vhost_map_has_other_on(map: &str, port: u16) -> bool {
    // Not ours, and not `httpd.conf` itself (where Apache would list the main
    // server if it ever shows it, which isn't a virtual host).
    let ours = |loc: &apache_conf::VhostLoc| {
        loc.file.ends_with(conf::SITES_CONF) || loc.file.ends_with("/conf/httpd.conf")
    };
    apache_conf::parse_vhost_map(map)
        .iter()
        .filter(|r| r.port == port)
        .any(|r| r.default.iter().any(|l| !ours(l)) || r.names.iter().any(|(_, l)| !ours(l)))
}

/// Apache's own listing maps the name to this app's sites file, and it
/// answers for the name (resolved to 127.0.0.1 here, so this doesn't depend
/// on the hosts file). Over HTTPS the certificate must validate against
/// Local HTTPS's authority.
fn check_served(
    root: &Path,
    site: &Site,
    ports: &conf::Ports,
    authority: Option<Vec<u8>>,
) -> Result<()> {
    let httpd = root.join("apache").join("bin").join("httpd.exe");
    let path = InstanceApache::for_root(root).map(|i| i.path_env());
    let map = crate::php_update::test_instance::vhost_map(&httpd, root, path)?;
    let listed = map.lines().any(|l| {
        l.contains(&format!(" {} (", site.domain)) && l.contains("xampp-toolbox-sites.conf")
    });
    if !listed {
        return Err(MigrateError::GateBlocked(format!(
            "Apache doesn't list {} among its sites (httpd -S)",
            site.domain
        )));
    }
    let headers_loaded = std::fs::read_to_string(root.join(r"apache\conf\httpd.conf"))
        .map(|c| headers_module_loaded(&c))
        .unwrap_or(true);
    let mut targets = vec![("http", ports.http, None)];
    if site.https {
        targets.push(("https", ports.https.unwrap_or(443), authority));
    }
    for (scheme, port, authority) in targets {
        let mut builder = crate::local_http::client_builder()
            .resolve(
                &site.domain,
                std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            )
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(15));
        if let Some(der) = authority {
            let cert = reqwest::Certificate::from_der(&der)
                .map_err(|e| MigrateError::Other(e.to_string()))?;
            builder = builder
                .tls_built_in_root_certs(false)
                .add_root_certificate(cert);
        }
        let client = builder
            .build()
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        let address = url(scheme, &site.domain, port);
        let response = client.get(&address).send().map_err(|e| {
            let mut detail = e.to_string();
            let mut source = std::error::Error::source(&e);
            while let Some(s) = source {
                detail = format!("{detail}: {s}");
                source = s.source();
            }
            MigrateError::GateBlocked(format!("Apache didn't answer at {address}: {detail}"))
        })?;
        let marker = response
            .headers()
            .get(conf::SITE_MARKER_HEADER)
            .map(|v| v.to_str().unwrap_or_default().to_string());
        answered_by_this_site(&site.domain, &address, marker.as_deref(), headers_loaded)?;
    }
    Ok(())
}

/// Whether `mod_headers` is loaded by an active line of `httpd.conf` (stock
/// XAMPP loads it). Without it the generated sites can't add their marker.
fn headers_module_loaded(httpd_conf: &str) -> bool {
    httpd_conf.lines().map(str::trim).any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("loadmodule") && lower.split_whitespace().nth(1) == Some("headers_module")
    })
}

/// The response came from this site's own virtual host: it carries the
/// marker the generated config adds. Another host (one bound to
/// `127.0.0.1:80` in httpd-vhosts.conf, or the same name defined elsewhere)
/// answers without it. When `mod_headers` isn't loaded no site can add it,
/// so an answer is all that can be checked.
fn answered_by_this_site(
    domain: &str,
    address: &str,
    marker: Option<&str>,
    headers_loaded: bool,
) -> Result<()> {
    match marker {
        Some(m) if m.eq_ignore_ascii_case(domain) => Ok(()),
        Some(other) => Err(MigrateError::GateBlocked(format!(
            "{address} was answered by the site for {other}, not {domain}. Another virtual host is catching this \
             name; look for a <VirtualHost 127.0.0.1:…> or a second ServerName {domain} in Apache's config"
        ))),
        None if !headers_loaded => Ok(()),
        None => Err(MigrateError::GateBlocked(format!(
            "Apache answered at {address}, but not from the site this app set up for {domain}. Another virtual \
             host is answering first: look in apache\\conf\\extra\\httpd-vhosts.conf (and any other included \
             file) for a <VirtualHost 127.0.0.1:…> or <VirtualHost localhost:…>, or a ServerName or ServerAlias \
             {domain}, and change it to *:… or remove it"
        ))),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoveReport {
    pub site: Site,
    /// No sites left: the sites file and the include are gone too.
    pub all_removed: bool,
}

/// Takes the site's virtual hosts and hosts entry out and restarts Apache.
/// The folder isn't touched; the HTTPS certificate keeps the name until it
/// is next issued.
pub fn remove(
    xampp_root: Option<&Path>,
    work_root: &Path,
    domain: &str,
    allow_production_writes: bool,
    hosts_file: Option<&Path>,
) -> Result<RemoveReport> {
    let previous = checked_state(work_root)?;
    let root = resolve_install_root(
        work_root,
        xampp_root.or(previous.as_ref().map(|s| s.xampp_root.as_path())),
    )?;
    let hosts_file = hosts_path(&root, hosts_file)?;
    let control = crate::php_update::switch::apache_control_for(
        &root,
        allow_production_writes,
        "Removing a local domain",
    )?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(work_root)?;
    let _hosts = crate::safety_io::operation_lock(&hosts_file)?;
    crate::local_config::recover(&root, work_root, &hosts_file, control.as_ref())?;
    let mut state = checked_state(work_root)?.ok_or_else(|| {
        MigrateError::GateBlocked("this app hasn't set up any local domains".into())
    })?;
    if crate::safety_io::normalized(&root)? != crate::safety_io::normalized(&state.xampp_root)? {
        return Err(MigrateError::GateBlocked(format!(
            "the local domains were set up for {}, not {}",
            state.xampp_root.display(),
            root.display()
        )));
    }
    let domain = domain.trim().to_ascii_lowercase();
    let index = state
        .sites
        .iter()
        .position(|s| s.domain == domain)
        .ok_or_else(|| {
            MigrateError::GateBlocked(format!("{domain} isn't one of this app's local domains"))
        })?;
    crate::component_swap::ensure_no_full_upgrade_open_for(work_root, "removing a local domain")?;
    // Removing only takes out what this work folder set up.
    crate::install_registry::claim(&root, work_root, crate::install_registry::Scope::Upgrade)?;
    hosts::ensure_writable(&hosts_file)?;
    let transaction =
        crate::local_config::Transaction::begin(&root, work_root, &hosts_file, control.as_ref())?;
    let site = state.sites.remove(index);
    let result = (|| -> Result<()> {
        write_and_restart(
            work_root,
            &root,
            &state.sites,
            &hosts_file,
            control.as_ref(),
            None,
            None,
        )?;
        let all_removed = state.sites.is_empty();
        if all_removed {
            std::fs::remove_file(work_root.join(STATE_FILE))?;
        } else {
            save_state(work_root, &state)?;
        }
        transaction.commit()
    })();
    if let Err(e) = result {
        return Err(crate::local_config::failed_change(
            e,
            transaction.rollback(control.as_ref()),
        ));
    }
    Ok(RemoveReport {
        site,
        all_removed: state.sites.is_empty(),
    })
}

#[cfg(test)]
mod other_vhost_tests {
    use super::*;

    #[test]
    fn a_vhost_in_any_included_file_keeps_localhost_as_its_default() {
        let other = "VirtualHost configuration:
*:80                   is a NameVirtualHost
         default server app.test (D:/xampp/apache/conf/extra/httpd-mysites.conf:3)
         port 80 namevhost app.test (D:/xampp/apache/conf/extra/httpd-mysites.conf:3)
";
        assert!(vhost_map_has_other_on(other, 80));
        assert!(!vhost_map_has_other_on(other, 8080));
        let ours = "VirtualHost configuration:
*:80                   is a NameVirtualHost
         default server a.test (D:/xampp/apache/conf/extra/xampp-toolbox-sites.conf:4)
         port 80 namevhost a.test (D:/xampp/apache/conf/extra/xampp-toolbox-sites.conf:4)
";
        assert!(!vhost_map_has_other_on(ours, 80));
        assert!(!vhost_map_has_other_on(
            "VirtualHost configuration:
",
            80
        ));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_site_saved_by_an_older_build_keeps_the_access_it_had() {
        let mut state = serde_json::json!({
            "xampp_root": "D:/xampp",
            "sites": [
                {"domain":"in.test","folder":"D:/xampp/htdocs/in","https":false,"added_at":"2026-01-01T00:00:00Z"},
                {"domain":"out.test","folder":"D:/work/out","https":false,"added_at":"2026-01-01T00:00:00Z"},
                {"domain":"lan-on.test","folder":"D:/work/a","https":false,"lan":true,"added_at":"2026-01-01T00:00:00Z"},
                {"domain":"lan-off.test","folder":"D:/xampp/htdocs/b","https":false,"lan":false,"added_at":"2026-01-01T00:00:00Z"},
                {"domain":"new.test","folder":"D:/xampp/htdocs/c","https":false,"local_only":true,"added_at":"2026-01-01T00:00:00Z"}
            ]
        });
        super::migrate_legacy_access(&mut state);
        let loaded: super::SitesState = serde_json::from_value(state).unwrap();
        let local_only: Vec<bool> = loaded.sites.iter().map(|s| s.local_only).collect();
        assert_eq!(local_only, vec![false, true, false, true, true]);
    }

    #[test]
    fn a_saved_state_without_its_install_folder_restricts_sites() {
        let mut state = serde_json::json!({
            "sites": [
                {"domain": "a.test", "folder": "D:/xampp/htdocs/a", "https": false, "added_at": "2026-01-01T00:00:00Z"},
                {"domain": "b.test", "folder": "D:/xampp/htdocs/b", "https": false, "lan": true, "added_at": "2026-01-01T00:00:00Z"}
            ]
        });
        super::migrate_legacy_access(&mut state);
        assert_eq!(state["sites"][0]["local_only"], true);
        assert_eq!(
            state["sites"][1]["local_only"], false,
            "an explicit old choice is kept"
        );
    }

    #[test]
    fn a_site_outside_htdocs_is_this_computer_only_unless_opened() {
        let root = Path::new(r"D:\xampp");
        assert!(!super::default_local_only(
            root,
            Path::new(r"D:\xampp\htdocs\shop")
        ));
        assert!(!super::default_local_only(
            root,
            Path::new(r"D:\xampp\htdocs")
        ));
        assert!(super::default_local_only(
            root,
            Path::new(r"D:\projects\shop")
        ));
        assert!(super::default_local_only(
            root,
            Path::new(r"D:\xampp\htdocs-old\shop")
        ));
    }

    /// The served check accepts only an answer carrying this site's marker,
    /// unless no site can add one (mod_headers not loaded).
    #[test]
    fn the_served_check_needs_this_sites_answer() {
        let a = "http://shop.test/";
        assert!(super::answered_by_this_site("shop.test", a, Some("shop.test"), true).is_ok());
        assert!(super::answered_by_this_site("shop.test", a, Some("SHOP.test"), true).is_ok());
        let other = super::answered_by_this_site("shop.test", a, Some("old.test"), true)
            .unwrap_err()
            .to_string();
        assert!(other.contains("old.test"), "{other}");
        let none = super::answered_by_this_site("shop.test", a, None, true)
            .unwrap_err()
            .to_string();
        assert!(none.contains("VirtualHost 127.0.0.1"), "{none}");
        assert!(super::answered_by_this_site("shop.test", a, None, false).is_ok());
        assert!(super::headers_module_loaded(
            "LoadModule alias_module modules/mod_alias.so\nLoadModule headers_module modules/mod_headers.so\n"
        ));
        assert!(!super::headers_module_loaded(
            "#LoadModule headers_module modules/mod_headers.so\n"
        ));
    }

    #[test]
    fn an_add_that_says_nothing_about_access_follows_the_folder() {
        let root = Path::new(r"D:\xampp");
        let inside = Path::new(r"D:\xampp\htdocs\shop");
        let outside = Path::new(r"D:\projects\shop");
        let resolve = |explicit: Option<bool>, folder: &Path| {
            explicit.unwrap_or_else(|| super::default_local_only(root, folder))
        };
        assert!(!resolve(None, inside));
        assert!(resolve(None, outside));
        assert!(
            !resolve(Some(false), outside),
            "ticking the box opens an outside folder"
        );
        assert!(resolve(Some(true), inside));
    }

    #[test]
    fn an_added_name_windows_doesnt_resolve_here_is_a_warning() {
        use std::net::IpAddr;
        let hosts = Path::new(r"C:\Windows\System32\drivers\etc\hosts");
        let local: Vec<IpAddr> = vec!["127.0.0.1".parse().unwrap(), "::1".parse().unwrap()];
        assert!(resolution_warning("shop.test", hosts, Ok(local)).is_none());
        let elsewhere =
            resolution_warning("shop.test", hosts, Ok(vec!["203.0.113.7".parse().unwrap()]))
                .unwrap();
        assert!(
            elsewhere.contains("203.0.113.7") && elsewhere.contains("flushdns"),
            "{elsewhere}"
        );
        let missing = resolution_warning(
            "shop.test",
            hosts,
            Err(std::io::Error::other("No such host is known")),
        )
        .unwrap();
        assert!(
            missing.contains("doesn't find shop.test") && missing.contains("DataBasePath"),
            "{missing}"
        );
        assert!(resolve("localhost").is_ok_and(|ips| ips.iter().all(|ip| ip.is_loopback())));
    }

    use super::*;

    struct EditFixture {
        base: PathBuf,
        root: PathBuf,
        work: PathBuf,
        hosts: PathBuf,
    }
    impl EditFixture {
        fn new() -> Self {
            let base =
                std::env::temp_dir().join(format!("sites-edit-{:016x}", rand::random::<u64>()));
            let (root, work, hosts) = (base.join("xampp"), base.join("work"), base.join("hosts"));
            for rel in [
                "apache/conf/extra",
                "mysql",
                "php",
                "htdocs/shop",
                "htdocs/other",
            ] {
                std::fs::create_dir_all(root.join(rel)).unwrap();
            }
            std::fs::create_dir_all(&work).unwrap();
            std::fs::write(
                root.join("apache/conf/httpd.conf"),
                conf::with_include("Listen 80\n", true),
            )
            .unwrap();
            let sites = vec![Site {
                domain: "shop.test".into(),
                folder: root.join("htdocs/shop"),
                https: false,
                path_prefixes: vec![],
                local_only: false,
                added_at: chrono::Utc::now(),
            }];
            std::fs::write(
                conf_file(&root, conf::SITES_CONF),
                conf::sites_conf(
                    &sites,
                    &conf::Ports {
                        http: 80,
                        https: None,
                    },
                    None,
                    &root.join("htdocs"),
                    true,
                )
                .unwrap(),
            )
            .unwrap();
            std::fs::write(
                &hosts,
                hosts::with_owned_domains(
                    "127.0.0.1 localhost\n10.0.0.2 unrelated.test\n",
                    &root,
                    &["shop.test".into()],
                    &[],
                )
                .unwrap(),
            )
            .unwrap();
            save_state(
                &work,
                &SitesState {
                    xampp_root: root.clone(),
                    sites,
                },
            )
            .unwrap();
            Self {
                base,
                root,
                work,
                hosts,
            }
        }
    }
    impl Drop for EditFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn editing_allows_its_owned_domain_but_not_unknown_or_colliding_sites() {
        let f = EditFixture::new();
        let check_edit = |name: &str, original: Option<&str>| {
            check_configuration(
                Some(&f.root),
                &f.work,
                name,
                &f.root.join("htdocs/shop"),
                false,
                Some(&f.hosts),
                false,
                original,
                &["/old/".into()],
            )
            .unwrap()
        };
        assert!(!check_edit("shop.test", None).ok);
        let same = check_edit("shop.test", Some("shop.test"));
        assert!(same.ok, "{:?}", same.findings);
        assert_eq!(same.path_prefixes, vec!["/old/"]);
        assert!(check_edit("renamed.test", Some("shop.test")).ok);
        assert!(!check_edit("renamed.test", Some("unknown.test")).ok);
        let mut state = checked_state(&f.work).unwrap().unwrap();
        let mut other = state.sites[0].clone();
        other.domain = "other.test".into();
        state.sites.push(other);
        save_state(&f.work, &state).unwrap();
        assert!(!check_edit("other.test", Some("shop.test")).ok);
        assert!(!check_edit("unrelated.test", Some("shop.test")).ok);
    }

    #[test]
    fn failed_edit_restores_the_original_site_hosts_and_saved_state() {
        use crate::php_update::test_instance::ApacheControl;
        struct Apache {
            sites_conf: PathBuf,
            fail_restart: bool,
        }
        impl ApacheControl for Apache {
            fn running(&self) -> Result<bool> {
                Ok(true)
            }
            fn config_test(&self) -> Result<()> {
                if !self.fail_restart
                    && std::fs::read_to_string(&self.sites_conf)?.contains("renamed.test")
                {
                    return Err(MigrateError::Other(
                        "injected edited-config rejection".into(),
                    ));
                }
                Ok(())
            }
            fn stop(&self) -> Result<()> {
                Ok(())
            }
            fn start(&self) -> Result<()> {
                if self.fail_restart
                    && std::fs::read_to_string(&self.sites_conf)?.contains("renamed.test")
                {
                    return Err(MigrateError::Other(
                        "injected edited-site restart failure".into(),
                    ));
                }
                Ok(())
            }
            fn describe(&self) -> String {
                "disposable edit fixture".into()
            }
        }
        for fail_restart in [false, true] {
            let f = EditFixture::new();
            let files = [
                conf_file(&f.root, "httpd.conf"),
                conf_file(&f.root, conf::SITES_CONF),
                f.hosts.clone(),
                f.work.join(STATE_FILE),
            ];
            let before: Vec<_> = files.iter().map(|p| std::fs::read(p).unwrap()).collect();
            let mut site = checked_state(&f.work).unwrap().unwrap().sites.remove(0);
            site.domain = "renamed.test".into();
            site.folder = f.root.join("htdocs/other");
            site.path_prefixes = vec!["/old/".into()];
            let opts = AddOptions {
                xampp_root: Some(&f.root),
                work_root: &f.work,
                domain: site.domain.clone(),
                folder: site.folder.clone(),
                https: false,
                local_only: Some(false),
                scope: TrustScope::CurrentUser,
                allow_production_writes: false,
                allow_outside_htdocs: false,
                hosts_file: Some(f.hosts.clone()),
                skip_trust: true,
            };
            let apache = Apache {
                sites_conf: files[1].clone(),
                fail_restart,
            };
            let error = apply_site_configuration(
                &opts,
                &f.root,
                &f.hosts,
                &apache,
                &site,
                vec![site.clone()],
            )
            .unwrap_err();
            assert!(error.to_string().contains("injected edited-"), "{error}");
            for (path, bytes) in files.iter().zip(before) {
                assert_eq!(std::fs::read(path).unwrap(), bytes, "{}", path.display());
            }
            assert!(!crate::local_config::pending(&f.work));
        }
    }

    #[test]
    fn only_a_test_instance_may_use_another_hosts_file() {
        let base = std::env::temp_dir().join(format!(
            "xampp-sites-hosts-path-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let refused = hosts_path(&base, Some(&base.join("hosts")))
            .unwrap_err()
            .to_string();
        assert!(refused.contains("test instance"), "{refused}");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_hosts_line_for_the_name_blocks_the_check_before_anything_changes() {
        let base = std::env::temp_dir().join(format!(
            "xampp-sites-hosts-conflict-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("xampp");
        let work = base.join("work");
        for dir in ["apache/conf/extra", "mysql", "php", "htdocs/shop"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 80\n").unwrap();
        let hosts = base.join("hosts");
        std::fs::write(&hosts, "127.0.0.1 localhost\n").unwrap();
        let blockers = |hosts_text: &str| {
            std::fs::write(&hosts, hosts_text).unwrap();
            check(
                Some(&root),
                &work,
                "shop.test",
                &root.join("htdocs/shop"),
                false,
                Some(&hosts),
                false,
            )
            .unwrap()
            .findings
            .into_iter()
            .filter(|f| matches!(f.level, Level::Blocker))
            .map(|f| f.message)
            .collect::<Vec<_>>()
        };
        assert!(
            blockers("127.0.0.1 localhost\n")
                .iter()
                .all(|m| !m.contains("hosts file")),
            "{:?}",
            blockers("127.0.0.1 localhost\n")
        );
        let found = blockers("127.0.0.1 localhost\n10.0.0.5 shop.test\n");
        assert!(
            found
                .iter()
                .any(|m| m.contains("already has") && m.contains("shop.test")),
            "{found:?}"
        );
        std::fs::write(&hosts, "127.0.0.1 localhost\n").unwrap();
        let named = |domain: &str, https: bool| {
            check(
                Some(&root),
                &work,
                domain,
                &root.join("htdocs/shop"),
                https,
                Some(&hosts),
                false,
            )
            .unwrap()
            .findings
            .into_iter()
            .filter(|f| matches!(f.level, Level::Blocker))
            .map(|f| f.message)
            .collect::<Vec<_>>()
        };
        // Only local-only names: not a real site's, not an HSTS-preloaded TLD.
        for real in ["shop.com", "shop.dev", "shop.app"] {
            assert!(
                named(real, false)
                    .iter()
                    .any(|m| m.contains("isn't a local-only name")),
                "{real}"
            );
        }
        assert!(
            named("shop.test", false).is_empty(),
            "{:?}",
            named("shop.test", false)
        );
        // HTTPS: the only HTTPS host answers to a non-local name, so nothing
        // could take the certificate; refused before any change.
        std::fs::write(root.join("apache/conf/httpd.conf"), "LoadModule ssl_module modules/mod_ssl.so\nListen 80\nInclude conf/extra/httpd-ssl.conf\n").unwrap();
        std::fs::write(root.join("apache/conf/extra/httpd-ssl.conf"), "Listen 443\n<VirtualHost _default_:443>\nServerName intranet.corp\nSSLEngine on\n</VirtualHost>\n").unwrap();
        let https = named("shop.test", true);
        assert!(https.iter().any(|m| m.contains("can take it")), "{https:?}");
        std::fs::write(root.join("apache/conf/extra/httpd-ssl.conf"), "Listen 443\n<VirtualHost _default_:443>\nServerName www.example.com:443\nSSLEngine on\n</VirtualHost>\n").unwrap();
        assert!(
            named("shop.test", true).is_empty(),
            "{:?}",
            named("shop.test", true)
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_under_htdocs_to_a_project_elsewhere_is_supported_but_not_to_xampps_folders() {
        let base = std::env::temp_dir().join(format!(
            "xampp-sites-junction-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("xampp");
        let work = base.join("work");
        for dir in ["apache/conf/extra", "mysql/data", "php", "htdocs"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::create_dir_all(base.join("projects/shop")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 80\n").unwrap();
        let hosts = base.join("hosts");
        std::fs::write(&hosts, "127.0.0.1 localhost\n").unwrap();
        let junction = |link: &str, target: &Path| {
            let made = crate::platform::command("cmd.exe")
                .args(["/c", "mklink", "/J"])
                .arg(
                    root.join("htdocs")
                        .join(link)
                        .display()
                        .to_string()
                        .replace('/', "\\"),
                )
                .arg(target.display().to_string().replace('/', "\\"))
                .output()
                .unwrap();
            assert!(
                made.status.success(),
                "{}",
                String::from_utf8_lossy(&made.stderr)
            );
        };
        junction("shop", &base.join("projects/shop"));
        junction("data", &root.join("mysql/data"));
        let findings = |link: &str| {
            check(
                Some(&root),
                &work,
                "shop.test",
                &root.join("htdocs").join(link),
                false,
                Some(&hosts),
                false,
            )
            .unwrap()
            .findings
        };
        let shop = findings("shop");
        assert!(
            !shop.iter().any(|f| matches!(f.level, Level::Blocker)),
            "{:?}",
            shop.iter().map(|f| &f.message).collect::<Vec<_>>()
        );
        assert!(shop
            .iter()
            .any(|f| matches!(f.level, Level::Warning) && f.message.contains("is a link to")));
        let data = findings("data");
        assert!(data
            .iter()
            .any(|f| matches!(f.level, Level::Blocker) && f.message.contains("can't be a site")));
        assert!(!lexically_under(
            &root.join("htdocs/../php"),
            &root.join("htdocs")
        ));
        // Junctions are removed without touching their targets.
        for link in ["shop", "data"] {
            std::fs::remove_dir(root.join("htdocs").join(link)).unwrap();
        }
        assert!(base.join("projects/shop").is_dir() && root.join("mysql/data").is_dir());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn xampps_own_folders_and_the_work_folder_are_never_sites() {
        let base = std::env::temp_dir().join(format!(
            "xampp-sites-protected-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("xampp");
        let work = root.join("toolbox-work");
        for dir in [
            "apache/conf/local-https",
            "mysql/data",
            "phpMyAdmin",
            "projects/tools",
            "htdocs",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::create_dir_all(&work).unwrap();
        for protected in [
            root.clone(),
            root.join("apache"),
            root.join("apache/conf"),
            root.join("apache/conf/local-https"),
            root.join("mysql/data"),
            root.join("phpMyAdmin"),
            work.clone(),
            base.clone(),
        ] {
            let reason = protected_folder_reason(&root, &work, &protected);
            assert!(
                reason
                    .as_deref()
                    .is_some_and(|r| r.contains("can't be a site")),
                "{}: {reason:?}",
                protected.display()
            );
        }
        assert_eq!(
            protected_folder_reason(&root, &work, &root.join("projects/tools")),
            None
        );
        // Same-prefix names aren't the protected folder.
        std::fs::create_dir_all(root.join("php-projects")).unwrap();
        assert_eq!(
            protected_folder_reason(&root, &work, &root.join("php-projects")),
            None
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn recorded_sites_missing_from_apache_are_reported() {
        let root =
            std::env::temp_dir().join(format!("xampp-sites-stale-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
        std::fs::write(conf_file(&root, "httpd.conf"), "Listen 80\n").unwrap();
        assert!(
            config_out_of_date(&root, false).is_none(),
            "nothing recorded, nothing missing"
        );
        assert!(config_out_of_date(&root, true).is_some());
        std::fs::write(
            conf_file(&root, "httpd.conf"),
            conf::with_include("Listen 80\n", true),
        )
        .unwrap();
        assert!(
            config_out_of_date(&root, true).is_some(),
            "include without the sites file"
        );
        std::fs::write(conf_file(&root, conf::SITES_CONF), "# sites\n").unwrap();
        assert!(config_out_of_date(&root, true).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_full_upgrade_preview_keeps_the_sites_and_their_include() {
        let base =
            std::env::temp_dir().join(format!("xampp-sites-carry-{:016x}", rand::random::<u64>()));
        let (prod, preview) = (base.join("xampp"), base.join("preview"));
        for root in [&prod, &preview] {
            std::fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
            std::fs::write(conf_file(root, "httpd.conf"), "Listen 80\r\n").unwrap();
        }
        assert!(
            carry_into_preview(&prod, &preview).unwrap().is_empty(),
            "no sites, nothing carried"
        );
        std::fs::write(
            conf_file(&prod, "httpd.conf"),
            conf::with_include("Listen 80\r\n", true),
        )
        .unwrap();
        std::fs::write(conf_file(&prod, conf::SITES_CONF), "# sites\n").unwrap();

        assert!(!carry_into_preview(&prod, &preview).unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(conf_file(&preview, conf::SITES_CONF)).unwrap(),
            "# sites\n"
        );
        assert!(
            config_out_of_date(&preview, true).is_none(),
            "the preview serves the sites"
        );
        // Running Assembly preview again doesn't add a second include.
        carry_into_preview(&prod, &preview).unwrap();
        let httpd = std::fs::read_to_string(conf_file(&preview, "httpd.conf")).unwrap();
        assert_eq!(httpd.matches(conf::INCLUDE_LINE).count(), 1, "{httpd}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn urls_leave_out_default_ports() {
        assert_eq!(url("http", "a.test", 80), "http://a.test/");
        assert_eq!(url("https", "a.test", 443), "https://a.test/");
        assert_eq!(url("https", "a.test", 8443), "https://a.test:8443/");
    }

    #[test]
    fn resolve_install_root_rejects_stale_state_root() {
        let work =
            std::env::temp_dir().join(format!("xampp-sites-root-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&work).unwrap();
        let old = work.join("old-xampp");
        let new = work.join("new-xampp");
        for root in [&old, &new] {
            for rel in ["apache/conf", "mysql", "php", "htdocs"] {
                std::fs::create_dir_all(root.join(rel)).unwrap();
            }
            std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 80\n").unwrap();
        }
        save_state(
            &work,
            &SitesState {
                xampp_root: old.clone(),
                sites: Vec::new(),
            },
        )
        .unwrap();
        let err = resolve_install_root(&work, Some(&new)).unwrap_err();
        assert!(err.to_string().contains("were set up for"), "{err}");
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn another_install_cannot_take_over_a_work_folders_local_domains() {
        let base = std::env::temp_dir().join(format!(
            "xampp-sites-takeover-{:016x}",
            rand::random::<u64>()
        ));
        let (a, b, work) = (base.join("a"), base.join("b"), base.join("work"));
        for root in [&a, &b] {
            for rel in ["apache/conf", "mysql", "php", "htdocs/shop"] {
                std::fs::create_dir_all(root.join(rel)).unwrap();
            }
            std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 80\n").unwrap();
        }
        std::fs::create_dir_all(&work).unwrap();
        let recorded = Site {
            domain: "shop.test".into(),
            folder: a.join("htdocs/shop"),
            https: false,
            path_prefixes: Vec::new(),
            local_only: false,
            added_at: chrono::Utc::now(),
        };
        save_state(
            &work,
            &SitesState {
                xampp_root: a.clone(),
                sites: vec![recorded],
            },
        )
        .unwrap();
        let before = std::fs::read(work.join(STATE_FILE)).unwrap();
        let refused = add(AddOptions {
            xampp_root: Some(&b),
            work_root: &work,
            domain: "other.test".into(),
            folder: b.join("htdocs/shop"),
            https: false,
            local_only: Some(false),
            scope: TrustScope::CurrentUser,
            allow_production_writes: true,
            allow_outside_htdocs: false,
            hosts_file: None,
            skip_trust: true,
        })
        .unwrap_err()
        .to_string();
        assert!(refused.contains("were set up for"), "{refused}");
        assert_eq!(
            std::fs::read(work.join(STATE_FILE)).unwrap(),
            before,
            "A's record is untouched"
        );
        let refused = remove(Some(&b), &work, "shop.test", true, None)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("were set up for"), "{refused}");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_damaged_https_record_is_shown_not_read_as_no_certificate() {
        let base = std::env::temp_dir().join(format!(
            "xampp-sites-damaged-https-{:016x}",
            rand::random::<u64>()
        ));
        let (root, work) = (base.join("xampp"), base.join("work"));
        for rel in ["apache/conf", "mysql", "php", "htdocs"] {
            std::fs::create_dir_all(root.join(rel)).unwrap();
        }
        std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 80\n").unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let clean = status(Some(&root), &work);
        assert!(
            !clean
                .https_blockers
                .iter()
                .any(|b| b.contains("local-https.json")),
            "{:?}",
            clean.https_blockers
        );
        std::fs::write(work.join(local_https::STATE_FILE), "{ truncated").unwrap();
        let damaged = status(Some(&root), &work);
        assert!(!damaged.certificate_set_up);
        assert!(
            damaged
                .https_blockers
                .iter()
                .any(|b| b.contains("local-https.json")),
            "{:?}",
            damaged.https_blockers
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
