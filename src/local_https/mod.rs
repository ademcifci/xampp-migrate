//! Local HTTPS: a certificate browsers trust for `https://localhost` and
//! the install's local site names. See docs/LOCAL_HTTPS_PLAN.md.
//!
//! Apply: make a one-off local authority limited to the chosen names, sign
//! Apache's certificate with it and discard its key (`cert`); point the
//! HTTPS virtual hosts those names cover at the new files (`apache_conf`);
//! `httpd -t`, restart Apache and check it serves the new certificate; then
//! ask Windows to trust the authority (`store`). A failure before Windows
//! is asked puts the config back and restarts Apache. Remove undoes it all.

pub mod apache_conf;
pub mod cert;
pub mod store;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::php_update::test_instance::{ApacheControl, InstanceApache};
pub use store::TrustScope;

/// Inside `apache\conf`, so it moves with the install's config.
pub const CERT_DIR: &str = "xampp-toolbox-https";
pub const STATE_FILE: &str = "local-https.json";
const SERVER_CRT: &str = "server.crt";
const SERVER_KEY: &str = "server.key";
const CA_CRT: &str = "local-authority.crt";

/// Always offered, and checked by default. Not `*.localhost`: browsers
/// refuse a wildcard directly under a one-word name.
pub const DEFAULT_NAMES: &[&str] = &["localhost", "127.0.0.1", "::1"];

/// What this tool set up, in the work folder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpsState {
    pub xampp_root: PathBuf,
    pub names: Vec<String>,
    pub scope: TrustScope,
    pub trusted: bool,
    pub https_port: u16,
    /// The local authority (public certificate), hex DER: what's trusted,
    /// and what to remove from the store.
    pub authority_der: String,
    pub authority_sha256: String,
    pub server_sha256: String,
    pub not_after: DateTime<Utc>,
    pub applied_at: DateTime<Utc>,
    #[serde(default)]
    pub removal_pending: bool,
    #[serde(default)]
    pub retired_authorities: Vec<RetiredAuthority>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetiredAuthority {
    pub scope: TrustScope,
    pub der: String,
}

impl HttpsState {
    /// The local authority's certificate, DER. A damaged or empty record is
    /// an error: an empty certificate matches nothing in a store, so cleanup
    /// would report an authority as removed while Windows still trusts it.
    /// For removing it from Windows' trust or comparing it; to add it to
    /// Windows' trust use [`Self::authority_to_trust`].
    pub fn authority(&self) -> Result<Vec<u8>> {
        self.authority_for(cert::AuthorityUse::Identify)
    }

    /// The authority, checked for being added to Windows' trust: every name
    /// it may sign for must be local.
    pub fn authority_to_trust(&self) -> Result<Vec<u8>> {
        self.authority_for(cert::AuthorityUse::Trust)
    }

    fn authority_for(&self, purpose: cert::AuthorityUse) -> Result<Vec<u8>> {
        match hex::decode(&self.authority_der) {
            Ok(der) if !der.is_empty() => {
                // The record is in the work folder, which unelevated
                // programs can rewrite; never trust (or remove) what it
                // names unless it is one of this tool's local authorities.
                cert::check_tool_authority(&der, purpose)?;
                Ok(der)
            }
            _ => Err(MigrateError::GateBlocked(
                "the recorded local authority certificate in local-https.json is damaged; the HTTPS state was kept. \
                 Remove the authority from Windows' Trusted Root store by hand (certmgr.msc), then restore or delete the record"
                    .into(),
            )),
        }
    }
}

pub fn state_path(work_root: &Path) -> PathBuf {
    work_root.join(STATE_FILE)
}

pub fn load_state(work_root: &Path) -> Option<HttpsState> {
    checked_state(work_root).ok().flatten()
}

pub fn checked_state(work_root: &Path) -> Result<Option<HttpsState>> {
    Ok(crate::safety_io::read_optional_json(&state_path(
        work_root,
    ))?)
}

fn save_state(work_root: &Path, state: &HttpsState) -> Result<()> {
    std::fs::create_dir_all(work_root)?;
    crate::safety_io::atomic_write(&state_path(work_root), &serde_json::to_vec_pretty(state)?)?;
    Ok(())
}

fn cert_dir(root: &Path) -> PathBuf {
    root.join("apache").join("conf").join(CERT_DIR)
}

/// How the config refers to the new files: absolute, forward slashes.
fn config_path(root: &Path, file: &str) -> String {
    format!("{}/{file}", cert_dir(root).display()).replace('\\', "/")
}

/// Apache's private key for Local HTTPS: whatever writes it back (a
/// restored snapshot) must keep it private.
pub fn is_private_key(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(SERVER_KEY))
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n.eq_ignore_ascii_case(CERT_DIR))
}

/// The certificate and key `apply` writes, as Apache's config names them
/// (Local domains points its HTTPS hosts at the same files).
pub fn certificate_files(root: &Path) -> (String, String) {
    (config_path(root, SERVER_CRT), config_path(root, SERVER_KEY))
}

/// A certificate as `openssl x509` (XAMPP's own copy) describes it.
#[derive(Debug, Clone, Serialize, Default)]
pub struct CertInfo {
    pub subject: String,
    pub issuer: String,
    pub not_after: String,
    pub expired: bool,
    pub names: Vec<String>,
    /// Made by this tool.
    pub ours: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct VhostStatus {
    #[serde(flatten)]
    pub vhost: apache_conf::Vhost,
    pub certificate_info: Option<CertInfo>,
    pub certificate_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NameChoice {
    pub name: String,
    /// Can only mean this computer or a private network.
    pub local: bool,
    /// Where it was found: "always offered" or the virtual host's file.
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HttpsStatus {
    pub xampp_root: Option<PathBuf>,
    pub error: Option<String>,
    pub test_instance: bool,
    pub https_port: Option<u16>,
    /// Why HTTPS can't be set up; empty when it can.
    pub blockers: Vec<String>,
    pub vhosts: Vec<VhostStatus>,
    pub names: Vec<NameChoice>,
    pub state: Option<HttpsState>,
    /// The authority in `state` is in its store now.
    pub trusted_now: bool,
    /// Set when the store couldn't be inspected: whether Windows trusts it
    /// is unknown (`trusted_now` is then false, but not a finding).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trust_check_error: Option<String>,
    /// Set when `state` records a certificate for this install that Apache no
    /// longer uses (a full upgrade or its rollback replaced the config).
    pub out_of_date: Option<String>,
    /// Set when this app's certificate expires within 30 days or has expired.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expiry_warning: Option<String>,
    pub configuration_recovery_pending: bool,
}

/// Browsers refuse a certificate the day it expires, with nothing in
/// XAMPP saying why. Warn a month ahead (HTTPS #17). Renewing makes a new
/// one-off authority (its key is never kept), so Windows asks to trust it.
pub(crate) fn expiry_warning(not_after: DateTime<Utc>, now: DateTime<Utc>) -> Option<String> {
    let day = not_after.format("%Y-%m-%d");
    let renew =
        "Set up HTTPS again below to renew it; Windows then asks you to trust the new certificate.";
    if not_after <= now {
        return Some(format!(
            "This certificate expired on {day}, so browsers refuse it. {renew}"
        ));
    }
    let days = (not_after - now).num_days();
    (days < 30).then(|| {
        format!(
            "This certificate expires on {day} (in {} day{}). {renew}",
            days.max(1),
            if days.max(1) == 1 { "" } else { "s" }
        )
    })
}

pub(crate) fn resolve_root(xampp_root: Option<&Path>) -> Result<PathBuf> {
    match xampp_root {
        Some(p) if crate::discover::is_probable_xampp(p) => Ok(p.to_path_buf()),
        Some(p) => Err(MigrateError::InstallNotFound(p.display().to_string())),
        None => crate::discover::auto_detect_root(),
    }
}

/// Refuses when `local-https.json` records a different install than `current`.
pub fn reject_stale_work_root_install(
    work_root: &Path,
    current: &Path,
    feature: &str,
) -> Result<()> {
    if let Some(state) = checked_state(work_root)? {
        let recorded = crate::safety_io::normalized(&state.xampp_root).ok();
        let now = crate::safety_io::normalized(current).ok();
        if recorded != now {
            return Err(MigrateError::GateBlocked(format!(
                "{feature} in this work folder was set up for {} but settings now point at {}. \
                 Remove it from the old install, or use a different work folder, before continuing.",
                state.xampp_root.display(),
                current.display()
            )));
        }
    }
    Ok(())
}

/// Settings/discovery, checked against `local-https.json` so stale work-root state
/// cannot target another install.
pub fn resolve_install_root(work_root: &Path, configured: Option<&Path>) -> Result<PathBuf> {
    let root = resolve_root(configured)?;
    reject_stale_work_root_install(work_root, &root, "Local HTTPS")?;
    Ok(root)
}

/// An Apache config file under `apache\conf`. `None` only when it doesn't
/// exist: one that can't be read or isn't UTF-8 is an error, never "nothing
/// there" (which would hide its hosts, ports and certificate users).
pub(crate) fn read_conf(root: &Path, rel: &str) -> Result<Option<String>> {
    let path = root.join("apache").join("conf").join(rel);
    match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "{} isn't UTF-8 text, so its settings can't be checked; save it as UTF-8. Nothing was changed",
                path.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(MigrateError::GateBlocked(format!(
            "{} can't be read ({e}), so its settings can't be checked. Nothing was changed",
            path.display()
        ))),
    }
}

fn all_vhosts(root: &Path) -> Result<Vec<apache_conf::Vhost>> {
    let mut out = Vec::new();
    for rel in apache_conf::SSL_CONFIGS {
        if let Some(text) = read_conf(root, rel)? {
            out.extend(apache_conf::vhosts(rel, &text));
        }
    }
    Ok(out)
}

fn https_port_of(root: &Path) -> Result<Option<u16>> {
    Ok(read_conf(root, "extra/httpd-ssl.conf")?.and_then(|t| apache_conf::https_port(&t)))
}

/// Reads only.
pub fn status(xampp_root: Option<&Path>, work_root: &Path) -> HttpsStatus {
    let mut status = work_status(work_root);
    let root = match resolve_root(xampp_root) {
        Ok(r) => r,
        Err(e) => {
            status.error = Some(e.to_string());
            return status;
        }
    };
    install_status(status, &root, work_root)
}

/// What the work folder alone says, when the install can't be used (moved,
/// removed, or no longer selected): enough for a pending trust cleanup,
/// which needs no install. `reason` says why the install is missing.
pub fn status_without_install(work_root: &Path, reason: String) -> HttpsStatus {
    let mut status = work_status(work_root);
    status.error = Some(reason);
    status
}

fn work_status(work_root: &Path) -> HttpsStatus {
    let state = load_state(work_root);
    let mut status = HttpsStatus {
        xampp_root: None,
        error: None,
        test_instance: false,
        https_port: None,
        blockers: Vec::new(),
        vhosts: Vec::new(),
        names: Vec::new(),
        trusted_now: false,
        trust_check_error: None,
        state,
        out_of_date: None,
        expiry_warning: None,
        configuration_recovery_pending: crate::local_config::pending(work_root),
    };
    status.expiry_warning = status
        .state
        .as_ref()
        .filter(|s| !s.removal_pending)
        .and_then(|s| expiry_warning(s.not_after, Utc::now()));
    if let Some(st) = status.state.clone().as_ref() {
        // "Your account" is whoever this process runs as. Elevated with
        // another administrator's password that is not the person at the
        // desktop, so their trusted certificates can't be read here: say so
        // instead of reporting a trusted certificate as not trusted.
        let account = if st.scope == TrustScope::CurrentUser {
            crate::elevation::require_desktop_account(
                "Reading your Windows account's trusted certificates",
            )
        } else {
            Ok(())
        };
        match account.and_then(|()| {
            st.authority()
                .and_then(|der| store::contains(st.scope, store::ROOT_STORE, &der))
        }) {
            Ok(trusted) => status.trusted_now = trusted,
            Err(e) => status.trust_check_error = Some(e.to_string()),
        }
    }
    status
}

fn install_status(mut status: HttpsStatus, root: &Path, work_root: &Path) -> HttpsStatus {
    let root = root.to_path_buf();
    status.test_instance = InstanceApache::for_root(&root).is_some();
    status.blockers = blockers(&root);
    let vhosts = match https_port_of(&root).and_then(|port| Ok((port, all_vhosts(&root)?))) {
        Ok((port, vhosts)) => {
            status.https_port = port;
            vhosts
        }
        Err(e) => {
            status.error = Some(e.to_string());
            return status;
        }
    };
    let openssl = root.join("apache").join("bin").join("openssl.exe");
    status.vhosts = vhosts
        .iter()
        .filter(|v| v.ssl)
        .map(|v| {
            let (info, error) = match &v.certificate {
                Some(path) => {
                    match describe_certificate(&openssl, &resolve_config_path(&root, path)) {
                        Ok(mut info) => {
                            info.ours = path
                                .replace('\\', "/")
                                .to_ascii_lowercase()
                                .contains(&format!("/{CERT_DIR}/"));
                            (Some(info), None)
                        }
                        Err(e) => (None, Some(e.to_string())),
                    }
                }
                None => (None, None),
            };
            VhostStatus {
                vhost: v.clone(),
                certificate_info: info,
                certificate_error: error,
            }
        })
        .collect();
    status.names = name_choices(&vhosts);
    let ours = status.state.as_ref().is_some_and(|s| {
        crate::safety_io::normalized(&s.xampp_root).ok() == crate::safety_io::normalized(&root).ok()
    });
    if ours && !certificate_in_use(&root, &vhosts) {
        status.out_of_date = Some(
            "Apache no longer uses the certificate this app set up (a full upgrade, or rolling one back, \
             replaced its configuration). Set up HTTPS again below to put it back."
                .into(),
        );
    }
    if status.state.as_ref().is_some_and(|s| s.removal_pending) {
        status.out_of_date = Some("Apache's previous HTTPS settings are back, but certificate trust cleanup is pending. Choose Remove again to finish cleanup.".into());
    }
    if crate::local_config::pending(work_root) {
        status.out_of_date = Some("A local configuration change was interrupted. Retry Set up or Remove to restore the saved settings, then reload this page.".into());
    }
    status.xampp_root = Some(root);
    status
}

/// This app's certificate files exist and some HTTPS virtual host uses them.
fn certificate_in_use(root: &Path, vhosts: &[apache_conf::Vhost]) -> bool {
    let dir = cert_dir(root);
    dir.join(SERVER_CRT).is_file()
        && dir.join(SERVER_KEY).is_file()
        && vhosts.iter().any(|v| {
            v.ssl
                && v.certificate.as_deref().is_some_and(|c| {
                    c.replace('\\', "/")
                        .to_ascii_lowercase()
                        .contains(&format!("/{CERT_DIR}/"))
                })
        })
}

/// Why HTTPS can't be set up on this install; empty when it can.
pub fn blockers(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let httpd = match read_conf(root, "httpd.conf") {
        Ok(text) => text,
        Err(e) => return vec![e.to_string()],
    };
    let (module, include) = httpd
        .map(|t| apache_conf::ssl_enabled(&t))
        .unwrap_or_default();
    if !module {
        out.push("Apache doesn't load mod_ssl (LoadModule ssl_module in httpd.conf is missing or commented out).".into());
    }
    if !include {
        out.push(
            "httpd.conf doesn't include conf/extra/httpd-ssl.conf, so Apache has no HTTPS port."
                .into(),
        );
    }
    match https_port_of(root) {
        Ok(Some(_)) => {}
        Ok(None) => out
            .push("httpd-ssl.conf has no active Listen line, so Apache has no HTTPS port.".into()),
        Err(e) => out.push(e.to_string()),
    }
    out
}

fn name_choices(vhosts: &[apache_conf::Vhost]) -> Vec<NameChoice> {
    let mut out: Vec<NameChoice> = DEFAULT_NAMES
        .iter()
        .map(|n| NameChoice {
            name: n.to_string(),
            local: true,
            source: "always offered".into(),
        })
        .collect();
    for v in vhosts {
        for name in v
            .names()
            .into_iter()
            .filter(|n| apache_conf::is_certifiable(n))
        {
            if !out.iter().any(|c| c.name == name) {
                out.push(NameChoice {
                    local: apache_conf::is_local_name(&name),
                    name,
                    source: v.file.clone(),
                });
            }
        }
    }
    out
}

/// Config paths are relative to Apache's ServerRoot (`apache`).
fn resolve_config_path(root: &Path, path: &str) -> PathBuf {
    let p = PathBuf::from(path.replace('/', "\\"));
    if p.is_absolute() {
        p
    } else {
        root.join("apache").join(p)
    }
}

pub fn describe_certificate(openssl: &Path, cert: &Path) -> Result<CertInfo> {
    if !cert.is_file() {
        return Err(MigrateError::Other(format!(
            "{} doesn't exist",
            cert.display()
        )));
    }
    let mut cmd = crate::platform::command(openssl);
    cmd.args([
        "x509",
        "-noout",
        "-subject",
        "-issuer",
        "-enddate",
        "-checkend",
        "0",
        "-ext",
        "subjectAltName",
        "-in",
    ])
    .arg(cert);
    let out = crate::platform::output_with_timeout(&mut cmd, crate::platform::SHORT_TIMEOUT)
        .map_err(|e| MigrateError::Other(format!("couldn't run {}: {e}", openssl.display())))?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !text.contains("notAfter=") {
        return Err(MigrateError::Other(format!(
            "couldn't read {}: {}",
            cert.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(parse_x509_text(&text))
}

pub(crate) fn parse_x509_text(text: &str) -> CertInfo {
    let mut info = CertInfo::default();
    let mut lines = text.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if let Some(v) = line.strip_prefix("subject=") {
            info.subject = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("issuer=") {
            info.issuer = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("notAfter=") {
            info.not_after = v.trim().to_string();
        } else if line == "Certificate will expire" {
            info.expired = true;
        } else if line.starts_with("X509v3 Subject Alternative Name") {
            if let Some(names) = lines.next() {
                info.names = names
                    .split(',')
                    .filter_map(|n| {
                        let n = n.trim();
                        n.strip_prefix("DNS:")
                            .or_else(|| n.strip_prefix("IP Address:"))
                            .map(str::to_string)
                    })
                    .collect();
            }
        }
    }
    info
}

/// Lower case, deduplicated; refuses anything that isn't a host name, a
/// `*.` wildcard or an IP address.
pub fn clean_names(names: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for raw in names {
        let name = raw.trim().to_ascii_lowercase();
        if name.is_empty() || out.contains(&name) {
            continue;
        }
        let host = name.strip_prefix("*.").unwrap_or(&name);
        let valid = name.parse::<std::net::IpAddr>().is_ok()
            || (!host.is_empty()
                && host.len() <= 253
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                }));
        if !valid {
            return Err(MigrateError::GateBlocked(format!(
                "'{raw}' isn't a host name or IP address"
            )));
        }
        if !apache_conf::is_certifiable(&name) {
            return Err(MigrateError::GateBlocked(format!(
                "browsers don't accept '{raw}': a wildcard can't sit directly on a one-word name. List the \
                 names instead (e.g. site{})",
                &name[1..]
            )));
        }
        out.push(name);
    }
    if out.is_empty() {
        return Err(MigrateError::GateBlocked(
            "choose at least one name for the certificate".into(),
        ));
    }
    Ok(out)
}

pub struct ApplyOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub names: Vec<String>,
    pub scope: TrustScope,
    /// The CLI's `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES`, or the app's typed
    /// confirmation. Not needed for a test instance.
    pub allow_production_writes: bool,
    /// Skip asking Windows to trust it (tests, or trusting later).
    pub skip_trust: bool,
    /// Check Apache serves it (see `verify_routes`). Local domains turns
    /// this off: its new site isn't in Apache yet, and it checks it itself.
    pub verify_served: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyReport {
    pub url: String,
    pub names: Vec<String>,
    pub not_after: DateTime<Utc>,
    /// `file:line` of each virtual host now using the certificate.
    pub changed: Vec<String>,
    /// HTTPS virtual hosts left alone, and why.
    pub left_alone: Vec<String>,
    pub scope: TrustScope,
    pub trusted: bool,
    /// Why Windows doesn't trust it yet, if it doesn't.
    pub trust_error: Option<String>,
    /// The authority from an earlier run was removed from the store.
    pub previous_removed: bool,
    /// The new authority is trusted, but an earlier one is still in its
    /// store: why its removal didn't happen (declined, denied). It stays
    /// recorded, and the next Trust or Remove retries it.
    #[serde(default)]
    pub old_authority_error: Option<String>,
    pub authority_file: PathBuf,
    /// Names Apache was checked to serve it for.
    pub verified: Vec<String>,
}

fn describe_vhost(v: &apache_conf::Vhost) -> String {
    let names = v.names();
    format!(
        "{}:{} ({})",
        v.file,
        v.line,
        if names.is_empty() {
            "the default HTTPS host".to_string()
        } else {
            names.join(", ")
        }
    )
}

/// Production paths `apply` overwrites (for snapshots before a site add).
pub fn production_apply_paths(root: &Path) -> Vec<PathBuf> {
    let dir = cert_dir(root);
    let mut touched: Vec<PathBuf> = apache_conf::SSL_CONFIGS
        .iter()
        .map(|rel| root.join("apache").join("conf").join(rel))
        .filter(|p| p.is_file())
        .collect();
    touched.extend([SERVER_CRT, SERVER_KEY, CA_CRT].map(|f| dir.join(f)));
    touched
}

/// A full upgrade's preview starts from the new XAMPP's own config. Puts
/// this tool's HTTPS setup back into it: the certificate files, and the
/// certificate lines of each `httpd-ssl.conf` host that uses them in
/// production, matched by its names (`httpd-vhosts.conf` is carried over
/// whole). The paths stay right: the preview becomes the production folder.
/// Returns what was carried, relative to the install.
pub fn carry_into_preview(production: &Path, preview: &Path) -> Result<Vec<String>> {
    let vhosts = all_vhosts(production)?;
    if !certificate_in_use(production, &vhosts) {
        return Ok(Vec::new());
    }
    let mut carried = Vec::new();
    let (from, to) = (cert_dir(production), cert_dir(preview));
    std::fs::create_dir_all(&to)?;
    for file in [SERVER_CRT, SERVER_KEY, CA_CRT] {
        if from.join(file).is_file() {
            if file == SERVER_KEY {
                // The preview becomes production: keep the key private there.
                crate::safety_io::atomic_write_private(
                    &to.join(file),
                    &std::fs::read(from.join(file))?,
                )?;
            } else {
                std::fs::copy(from.join(file), to.join(file))?;
            }
            carried.push(format!("apache/conf/{CERT_DIR}/{file}"));
        }
    }
    let ssl = "extra/httpd-ssl.conf";
    let (crt, key) = certificate_files(production);
    let names_of = |v: &apache_conf::Vhost| {
        let mut names = v.names();
        names.sort();
        names
    };
    let ours: Vec<Vec<String>> = vhosts
        .iter()
        .filter(|v| {
            v.ssl
                && v.file == ssl
                && v.certificate.as_deref().is_some_and(|c| {
                    c.replace('\\', "/")
                        .to_ascii_lowercase()
                        .contains(&format!("/{CERT_DIR}/"))
                })
        })
        .map(names_of)
        .collect();
    if let (false, Some(text)) = (ours.is_empty(), read_conf(preview, ssl)?) {
        let starts: Vec<usize> = apache_conf::vhosts(ssl, &text)
            .iter()
            .filter(|v| v.ssl && ours.contains(&names_of(v)))
            .map(|v| v.line)
            .collect();
        if !starts.is_empty() {
            let path = preview.join("apache").join("conf").join(ssl);
            crate::safety_io::atomic_write(
                &path,
                apache_conf::point_at(&text, &starts, &crt, &key).as_bytes(),
            )?;
            carried.push(format!("apache/conf/{ssl}"));
        }
    }
    Ok(carried)
}

/// The HTTPS virtual hosts that get the certificate, and descriptions of
/// those left alone. Err if none would use it.
fn select_vhosts<'a>(
    vhosts: &'a [apache_conf::Vhost],
    names: &[String],
) -> Result<(Vec<&'a apache_conf::Vhost>, Vec<String>)> {
    let (chosen, others): (Vec<_>, Vec<_>) = vhosts
        .iter()
        .filter(|v| v.ssl)
        .partition(|v| apache_conf::should_change(v, names));
    if chosen.is_empty() {
        return Err(MigrateError::GateBlocked(
            "none of the HTTPS virtual hosts answers only to the chosen names; nothing would use the certificate".into(),
        ));
    }
    let left_alone = others
        .iter()
        .map(|v| format!("{}: answers to names not chosen", describe_vhost(v)))
        .collect();
    Ok((chosen, left_alone))
}

/// Why a certificate for `names` couldn't be applied here, found before
/// anything changes: no HTTPS virtual host would take it, or a config
/// can't be read. `None`: it can.
pub fn certificate_blocker(root: &Path, names: &[String]) -> Option<String> {
    let names = match clean_names(names) {
        Ok(names) => names,
        Err(e) => return Some(e.to_string()),
    };
    match all_vhosts(root).and_then(|vhosts| select_vhosts(&vhosts, &names).map(|_| ())) {
        Ok(()) => None,
        Err(e) => Some(format!(
            "{e}. An HTTPS local domain shares Local HTTPS's certificate with an HTTPS host in httpd-ssl.conf that \
             answers only to local names (as XAMPP's default one does); none here can take it. Use HTTP for this \
             domain, or set up Local HTTPS first"
        )),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HttpsPlan {
    pub names: Vec<String>,
    /// Virtual hosts that would use the certificate.
    pub changed: Vec<String>,
    pub left_alone: Vec<String>,
}

/// Local HTTPS only certifies local names. Windows trusts the authority for
/// the names it is constrained to, and the server key sits on disk: a real
/// domain here would let whoever reads that key impersonate the real site on
/// this computer.
pub fn require_local_names(names: &[String]) -> Result<()> {
    let public: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|n| !apache_conf::is_local_name(n))
        .collect();
    if public.is_empty() {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "Local HTTPS only issues certificates for local names (localhost, 127.0.0.1, ::1, or a name ending \
         in .test, .localhost, .local, .lan, .internal, .home.arpa or .invalid; a one-word name such as nas would \
         let the certificate authority sign for a whole top-level domain, so use nas.lan instead). Not local: {}. \
         Untick it; nothing was changed",
        public.join(", ")
    )))
}

/// What `apply` would change for these names. Reads only.
pub fn plan(xampp_root: Option<&Path>, names: &[String]) -> Result<HttpsPlan> {
    let root = resolve_root(xampp_root)?;
    let names = clean_names(names)?;
    require_local_names(&names)?;
    let vhosts = all_vhosts(&root)?;
    let (chosen, left_alone) = select_vhosts(&vhosts, &names)?;
    Ok(HttpsPlan {
        changed: chosen.iter().map(|v| describe_vhost(v)).collect(),
        left_alone,
        names,
    })
}

pub fn apply(opts: ApplyOptions) -> Result<ApplyReport> {
    let work_root = opts.work_root;
    // The work folder's record names the install it was set up for; another
    // install must not take it over (and retire its certificate).
    let root = resolve_install_root(work_root, opts.xampp_root)?;
    crate::safety_io::separate(&root, work_root)?;
    let names = clean_names(&opts.names)?;
    require_local_names(&names)?;
    let control = crate::php_update::switch::apache_control_for(
        &root,
        opts.allow_production_writes,
        "Setting up Local HTTPS",
    )?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(work_root)?;
    let hosts_file = crate::local_sites::hosts::system_path();
    let _hosts = crate::safety_io::operation_lock(&hosts_file)?;
    crate::local_config::recover(&root, work_root, &hosts_file, control.as_ref())?;
    if opts.scope == TrustScope::AllUsers && !opts.skip_trust {
        crate::elevation::require_elevated("Trusting the certificate for every account")?;
    }
    if let Some(problem) = blockers(&root).first() {
        return Err(MigrateError::GateBlocked(problem.clone()));
    }
    let port = https_port_of(&root)?
        .ok_or_else(|| {
            MigrateError::GateBlocked(
                "httpd-ssl.conf has no active Listen line for HTTPS (Local HTTPS blockers should have caught this)"
                    .into(),
            )
        })?;
    crate::component_swap::ensure_no_full_upgrade_open_for(work_root, "setting up HTTPS")?;
    crate::install_registry::claim(
        &root,
        work_root,
        crate::install_registry::Scope::LocalConfig,
    )?;
    let previous = checked_state(work_root)?;
    if previous.as_ref().is_some_and(|s| s.removal_pending) {
        return Err(MigrateError::GateBlocked(
            "certificate trust removal is pending; retry Remove before setting up HTTPS again"
                .into(),
        ));
    }

    ensure_names_cover_local_sites(&root, &names)?;
    let vhosts = all_vhosts(&root)?;
    let (chosen, left_alone) = select_vhosts(&vhosts, &names)?;

    crate::jobs::report_progress("Making the certificate");
    let label = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "this computer".into());
    let issued = cert::issue(&names, &label)?;

    let dir = cert_dir(&root);
    let conf_files: Vec<PathBuf> = apache_conf::SSL_CONFIGS
        .iter()
        .map(|rel| root.join("apache").join("conf").join(rel))
        .filter(|p| p.is_file())
        .collect();
    crate::jobs::check_cancelled()?;
    let transaction = crate::local_config::Transaction::begin_without_hosts(
        &root,
        work_root,
        &hosts_file,
        control.as_ref(),
    )?;

    let mut retired_authorities = previous
        .as_ref()
        .map(|s| s.retired_authorities.clone())
        .unwrap_or_default();
    if let Some(prev) = previous.as_ref() {
        retired_authorities.push(RetiredAuthority {
            scope: prev.scope,
            der: prev.authority_der.clone(),
        });
    }
    let state = HttpsState {
        xampp_root: root.clone(),
        names: names.clone(),
        scope: opts.scope,
        trusted: false,
        https_port: port,
        authority_der: hex::encode(&issued.ca_der),
        authority_sha256: issued.ca_sha256.clone(),
        server_sha256: issued.server_sha256.clone(),
        not_after: issued.not_after,
        applied_at: Utc::now(),
        removal_pending: false,
        retired_authorities,
    };

    let result = (|| -> Result<(Vec<String>, Vec<String>)> {
        std::fs::create_dir_all(&dir)?;
        crate::safety_io::atomic_write(&dir.join(SERVER_CRT), issued.server_pem.as_bytes())?;
        crate::safety_io::atomic_write_private(
            &dir.join(SERVER_KEY),
            issued.server_key_pem.as_bytes(),
        )?;
        crate::safety_io::atomic_write(&dir.join(CA_CRT), issued.ca_pem.as_bytes())?;
        let crt = config_path(&root, SERVER_CRT);
        let key = config_path(&root, SERVER_KEY);
        let mut changed = Vec::new();
        for path in &conf_files {
            let rel = path
                .strip_prefix(root.join("apache").join("conf"))
                .map(|p| p.display().to_string().replace('\\', "/"))
                .unwrap_or_default();
            let starts: Vec<usize> = chosen
                .iter()
                .filter(|v| v.file == rel)
                .map(|v| v.line)
                .collect();
            if starts.is_empty() {
                continue;
            }
            let text = std::fs::read_to_string(path)?;
            crate::safety_io::atomic_write(
                path,
                apache_conf::point_at(&text, &starts, &crt, &key).as_bytes(),
            )?;
            changed.extend(starts.iter().map(|l| format!("{rel}:{l}")));
        }
        crate::jobs::report_progress("Checking Apache's configuration");
        control.config_test()?;
        crate::jobs::report_progress(&format!("Restarting {}", control.describe()));
        control.stop()?;
        control.start()?;
        let verified = if opts.verify_served {
            crate::jobs::report_progress("Checking Apache serves the new certificate");
            verify_routes(&root, port, &names, &crt, &issued.ca_der)?
        } else {
            Vec::new()
        };
        save_state(work_root, &state)?;
        transaction.commit()?;
        Ok((changed, verified))
    })();
    let (changed, verified) = match result {
        Ok(c) => c,
        Err(e) => {
            crate::jobs::report_progress("Putting the previous HTTPS settings back");
            return Err(crate::local_config::failed_change(
                e,
                transaction.rollback(control.as_ref()),
            ));
        }
    };

    let mut state = state;
    let mut trust_error = None;
    let mut old_authority_error = None;
    if !opts.skip_trust && transaction.is_outer() {
        crate::jobs::report_progress(&format!(
            "Asking Windows to trust it for {}",
            opts.scope.describe()
        ));
        match trust_reporting_cleanup(work_root, opts.scope) {
            Ok((trusted, cleanup)) => {
                state = trusted;
                old_authority_error = cleanup;
            }
            Err(e) => {
                trust_error = Some(e.to_string());
                if let Some(saved) = load_state(work_root) {
                    state = saved;
                }
            }
        }
    }
    let previous_removed = previous.is_some() && state.retired_authorities.is_empty();
    let host = verified.first().map(|s| s.as_str()).unwrap_or("localhost");
    Ok(ApplyReport {
        url: if port == 443 {
            format!("https://{host}/")
        } else {
            format!("https://{host}:{port}/")
        },
        verified,
        names,
        not_after: issued.not_after,
        changed,
        left_alone,
        scope: opts.scope,
        trusted: state.trusted,
        trust_error,
        previous_removed,
        old_authority_error,
        authority_file: dir.join(CA_CRT),
    })
}

/// Asks Apache (`httpd -S`) which virtual host each chosen name goes to on
/// the HTTPS port, then connects as each name (up to five) that lands on a
/// host using the new certificate. Apache sends a name no host claims to
/// the port's first host, which isn't always the one that was changed (a
/// `_default_` host loses to any `*:443` host), so `localhost` alone proves
/// nothing. Err if no name lands on a changed host. Returns the names
/// checked.
fn verify_routes(
    root: &Path,
    port: u16,
    names: &[String],
    crt: &str,
    authority_der: &[u8],
) -> Result<Vec<String>> {
    let crt = crt.replace('\\', "/");
    let mut ours: Vec<apache_conf::VhostLoc> = Vec::new();
    for rel in apache_conf::SSL_CONFIGS {
        let path = root.join("apache").join("conf").join(rel);
        let Some(text) = read_conf(root, rel)? else {
            continue;
        };
        ours.extend(
            apache_conf::vhosts(rel, &text)
                .into_iter()
                .filter(|v| {
                    v.certificate
                        .as_deref()
                        .is_some_and(|c| c.replace('\\', "/").eq_ignore_ascii_case(&crt))
                })
                .map(|v| apache_conf::VhostLoc::new(&path.display().to_string(), v.line)),
        );
    }
    let httpd = root.join("apache").join("bin").join("httpd.exe");
    let path = InstanceApache::for_root(root).map(|i| i.path_env());
    let routes = apache_conf::parse_vhost_map(&crate::php_update::test_instance::vhost_map(
        &httpd, root, path,
    )?);
    let mut verified = Vec::new();
    let mut elsewhere = Vec::new();
    for name in names
        .iter()
        .filter(|n| n.parse::<std::net::IpAddr>().is_err() && !n.starts_with("*."))
    {
        match apache_conf::route(&routes, port, name) {
            Some(loc) if ours.contains(&loc) => verified.push(name.clone()),
            Some(loc) => elsewhere.push(format!("{name} goes to {loc}")),
            None => elsewhere.push(format!("nothing answers for {name}")),
        }
    }
    if verified.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "Apache doesn't send any of the chosen names to a site that uses the new certificate on port {port} ({}). \
             Choose the name of one of those sites too",
            elsewhere.join("; ")
        )));
    }
    for name in verified.iter().take(5) {
        check_served(port, authority_der, name)?;
    }
    Ok(verified)
}

/// Connects to Apache on 127.0.0.1 as `name`, trusting only the new
/// authority: succeeds only if Apache serves the new certificate for it.
fn check_served(port: u16, authority_der: &[u8], name: &str) -> Result<()> {
    let authority = reqwest::Certificate::from_der(authority_der)
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    let client = crate::local_http::client_builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(authority)
        .resolve(name, std::net::SocketAddr::from(([127, 0, 0, 1], port)))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    client
        .get(format!("https://{name}:{port}/"))
        .send()
        .map(|_| ())
        .map_err(|e| {
            let mut detail = e.to_string();
            let mut source = std::error::Error::source(&e);
            while let Some(s) = source {
                detail = format!("{detail}: {s}");
                source = s.source();
            }
            MigrateError::GateBlocked(format!(
                "Apache doesn't serve the new certificate for {name} on port {port}: {detail}"
            ))
        })
}

/// What [`trust`] did: the current authority is trusted.
#[derive(Debug, Clone, Serialize)]
pub struct TrustReport {
    pub state: HttpsState,
    /// Why an earlier authority from this tool is still trusted, if one is.
    pub old_authority_error: Option<String>,
}

/// Asks Windows again to trust the current certificate (after the answer
/// was No, or for another scope).
/// Trusts the current authority. Removing earlier authorities is a separate
/// result: Err only when the current one couldn't be trusted.
pub fn trust(work_root: &Path, scope: TrustScope) -> Result<TrustReport> {
    trust_reporting_cleanup(work_root, scope).map(|(state, old_authority_error)| TrustReport {
        state,
        old_authority_error,
    })
}

/// [`trust`], plus why an earlier authority is still trusted, if one is.
pub fn trust_reporting_cleanup(
    work_root: &Path,
    scope: TrustScope,
) -> Result<(HttpsState, Option<String>)> {
    trust_with(
        work_root,
        scope,
        |scope, der| {
            current_user_is_desktop_account(
                scope,
                "Trusting the certificate for your Windows account",
            )?;
            store::add(scope, store::ROOT_STORE, der)
        },
        |scope, der| {
            current_user_is_desktop_account(
                scope,
                "Removing the certificate from your Windows account",
            )?;
            store::remove(scope, store::ROOT_STORE, der).map(|_| ())
        },
    )
}

/// CurrentUser store changes only for the account signed in to this desktop.
fn current_user_is_desktop_account(scope: TrustScope, action: &str) -> Result<()> {
    if scope == TrustScope::CurrentUser {
        crate::elevation::require_desktop_account(action)?;
    }
    Ok(())
}

fn trust_with(
    work_root: &Path,
    scope: TrustScope,
    add: impl FnOnce(TrustScope, &[u8]) -> Result<()>,
    remove: impl FnMut(TrustScope, &[u8]) -> Result<()>,
) -> Result<(HttpsState, Option<String>)> {
    let _work = crate::safety_io::operation_lock(work_root)?;
    crate::local_config::ensure_no_pending(work_root)?;
    let mut state = checked_state(work_root)?.ok_or_else(|| {
        MigrateError::GateBlocked("this tool hasn't set up a certificate yet".into())
    })?;
    if state.removal_pending {
        return Err(MigrateError::GateBlocked(
            "certificate removal is pending; retry Remove to finish cleanup".into(),
        ));
    }
    if scope == TrustScope::AllUsers {
        crate::elevation::require_elevated("Trusting the certificate for every account")?;
    }
    if state.scope != scope {
        state.retired_authorities.push(RetiredAuthority {
            scope: state.scope,
            der: state.authority_der.clone(),
        });
        state.scope = scope;
        state.trusted = false;
        save_state(work_root, &state)?;
    }
    add(scope, &state.authority_to_trust()?)?;
    state.scope = scope;
    state.trusted = true;
    save_state(work_root, &state)?;
    // The new authority is trusted from here on, whatever happens to the old
    // ones; a declined or denied removal keeps them recorded for a retry.
    let cleanup = cleanup_retired(work_root, &mut state, remove)
        .err()
        .map(|e| format!("an earlier certificate authority from this tool is still trusted: {e}. Trust again (or Remove) to retry"));
    Ok((state, cleanup))
}

fn cleanup_retired(
    work: &Path,
    state: &mut HttpsState,
    mut remove: impl FnMut(TrustScope, &[u8]) -> Result<()>,
) -> Result<()> {
    while let Some(old) = state.retired_authorities.last() {
        let der = hex::decode(&old.der).map_err(|_| {
            MigrateError::GateBlocked(
                "invalid retired certificate identity; preserve the HTTPS state".into(),
            )
        })?;
        cert::check_tool_authority(&der, cert::AuthorityUse::Identify)?;
        if !(old.scope == state.scope && old.der == state.authority_der && !state.removal_pending) {
            remove(old.scope, &der)?;
        }
        state.retired_authorities.pop();
        save_state(work, state)?;
    }
    Ok(())
}

fn finish_removal(
    work: &Path,
    state: &mut HttpsState,
    mut remove: impl FnMut(TrustScope, &[u8]) -> Result<()>,
) -> Result<PathBuf> {
    // Remove even if the saved trusted flag is false: a process could have
    // died after adding trust but before updating that flag.
    remove(state.scope, &state.authority()?)?;
    cleanup_retired(work, state, &mut remove)?;
    let archived = work
        .join("reports")
        .join(format!("local-https-{:032x}.json", rand::random::<u128>()));
    crate::safety_io::atomic_write(&archived, &serde_json::to_vec_pretty(state)?)?;
    std::fs::remove_file(state_path(work))?;
    Ok(archived)
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoveReport {
    pub restored_lines: usize,
    /// Windows had been told to trust it.
    pub was_trusted: bool,
    /// It isn't trusted any more (or never was).
    pub untrusted: bool,
    pub trust_error: Option<String>,
    pub state_archived_to: Option<PathBuf>,
}

/// The host names of Local domains' HTTPS sites that use this tool's
/// certificate, read from Apache's own sites file (not the work-folder
/// state, which may be lost or changed). An unreadable file is an error.
fn local_site_certificate_names(root: &Path) -> Result<Vec<String>> {
    let rel = crate::local_sites::conf::SITES_CONF;
    let path = root.join("apache/conf").join(rel);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(MigrateError::GateBlocked(format!(
                "{} can't be read ({e}); nothing was changed",
                path.display()
            )))
        }
    };
    let certificates = crate::safety_io::normalized(&cert_dir(root))?;
    let mut names = Vec::new();
    for vhost in apache_conf::vhosts(rel, &text) {
        let mut uses = false;
        for reference in [vhost.certificate.as_deref(), vhost.key.as_deref()]
            .into_iter()
            .flatten()
        {
            uses |= crate::safety_io::normalized(&resolve_config_path(root, reference))?
                .starts_with(&certificates);
        }
        if uses {
            for name in vhost.names() {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    Ok(names)
}

/// Local domains owns a separate config file. Never delete certificates
/// referenced by it, even if its work-folder state was lost or changed.
fn ensure_no_local_site_certificate_dependencies(root: &Path) -> Result<()> {
    if !local_site_certificate_names(root)?.is_empty() {
        return Err(MigrateError::GateBlocked(
            "Local domains still uses this HTTPS certificate. Remove the HTTPS local domains before removing Local HTTPS; their folders will be kept.".into()
        ));
    }
    Ok(())
}

/// A new certificate replaces the one HTTPS local domains are served with,
/// so it must keep covering their names.
fn ensure_names_cover_local_sites(root: &Path, names: &[String]) -> Result<()> {
    let missing: Vec<String> = local_site_certificate_names(root)?
        .into_iter()
        .filter(|site| !names.iter().any(|n| n.eq_ignore_ascii_case(site)))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "the new certificate wouldn't cover {}, which HTTPS local domains serve with it; include {} or remove \
         those local domains first. Nothing was changed",
        missing.join(", "),
        if missing.len() == 1 { "that name" } else { "those names" }
    )))
}

/// Only Windows' trust is left to clean up: no install file changes, so no
/// install (or typed folder) is needed for it.
pub fn removal_pending(work_root: &Path) -> Result<bool> {
    Ok(checked_state(work_root)?.is_some_and(|s| s.removal_pending))
}

fn finish_pending_removal(work_root: &Path) -> Result<RemoveReport> {
    finish_pending_removal_with(work_root, |scope, der| {
        current_user_is_desktop_account(
            scope,
            "Removing the certificate from your Windows account",
        )?;
        if scope == TrustScope::AllUsers {
            crate::elevation::require_elevated("Removing a certificate trusted for every account")?;
        }
        store::remove(scope, store::ROOT_STORE, der).map(|_| ())
    })
}

fn finish_pending_removal_with(
    work_root: &Path,
    remove: impl FnMut(TrustScope, &[u8]) -> Result<()>,
) -> Result<RemoveReport> {
    let _work = crate::safety_io::operation_lock(work_root)?;
    let mut state = checked_state(work_root)?
        .filter(|s| s.removal_pending)
        .ok_or_else(|| MigrateError::GateBlocked("no certificate removal is pending".into()))?;
    let (untrusted, trust_error, archived) = match finish_removal(work_root, &mut state, remove) {
        Ok(archived) => (true, None, Some(archived)),
        Err(e) => (
            false,
            Some(format!(
                "{e}. Removal is still recorded; open Local HTTPS and retry Remove."
            )),
            None,
        ),
    };
    Ok(RemoveReport {
        restored_lines: 0,
        was_trusted: state.trusted,
        untrusted,
        trust_error,
        state_archived_to: archived,
    })
}

/// Every `.conf` file under `apache\conf` (with `restored` texts standing in
/// for the files about to be rewritten) must not reference the certificate
/// folder. An unreadable file can't be checked, so it refuses too.
fn ensure_no_unmarked_certificate_references(
    root: &Path,
    restored: &[(PathBuf, String)],
) -> Result<()> {
    let conf = root.join("apache").join("conf");
    let certificates = cert_dir(root);
    let relative = Path::new("conf").join(CERT_DIR);
    let mut users = Vec::new();
    let mut pending = vec![conf.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if !same_dir(&path, &certificates) {
                    pending.push(path);
                }
                continue;
            }
            if !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("conf"))
            {
                continue;
            }
            let text = match restored.iter().find(|(p, _)| same_dir(p, &path)) {
                Some((_, text)) => text.clone(),
                None => std::fs::read_to_string(&path).map_err(|e| {
                    MigrateError::GateBlocked(format!(
                        "{} can't be read to check whether it uses the certificate ({e}); nothing was changed",
                        path.display()
                    ))
                })?,
            };
            // Absolute, or relative to ServerRoot (`conf/local-https/...`).
            if crate::path_rewrite::contains_root(&text, &certificates)
                || crate::path_rewrite::contains_root(&text, &relative)
            {
                users.push(
                    path.strip_prefix(&conf)
                        .unwrap_or(&path)
                        .display()
                        .to_string(),
                );
            }
        }
    }
    if users.is_empty() {
        return Ok(());
    }
    users.sort();
    Err(MigrateError::GateBlocked(format!(
        "{} still use the certificate in {} in lines this tool didn't mark (a config counts whether or not Apache \
         loads it right now: a spare copy would break a later restart that includes it). Removing the certificate \
         would stop Apache at its next restart. Point those lines at another certificate or delete them (or move \
         the spare config out of apache\\conf), then remove again; nothing was changed",
        users.join(", "),
        certificates.display()
    )))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (
        crate::safety_io::normalized(a),
        crate::safety_io::normalized(b),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Where `remove` moves the certificate folder while it checks that Apache's
/// restored configuration no longer needs it.
fn cert_aside_dir(root: &Path) -> PathBuf {
    root.join("apache")
        .join("conf")
        .join(format!("{CERT_DIR}-removing"))
}

/// Takes the certificate folder out of Apache's reach (same volume, so a
/// rename) without deleting it yet.
fn set_certificates_aside(root: &Path) -> Result<()> {
    let aside = cert_aside_dir(root);
    // A leftover from an earlier removal that was already completed.
    match std::fs::remove_dir_all(&aside) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        result => result?,
    }
    match std::fs::rename(cert_dir(root), &aside) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => Ok(result?),
    }
}

/// Undoes [`set_certificates_aside`] (a refused or failed removal, or one
/// interrupted before it was committed). Files already back in the
/// certificate folder are kept; the snapshot restore rewrites them anyway.
pub(crate) fn put_certificates_back(root: &Path) -> Result<()> {
    let aside = cert_aside_dir(root);
    if !aside.try_exists()? {
        return Ok(());
    }
    let dir = cert_dir(root);
    if !dir.try_exists()? {
        std::fs::rename(&aside, &dir)?;
        return Ok(());
    }
    for entry in std::fs::read_dir(&aside)? {
        let entry = entry?;
        let target = dir.join(entry.file_name());
        if !target.try_exists()? {
            std::fs::rename(entry.path(), target)?;
        }
    }
    std::fs::remove_dir_all(&aside)?;
    Ok(())
}

/// The install side of `remove`, as one local-config transaction: restores
/// the marked lines and sets the certificate folder aside, so Apache's own
/// check covers every config it loads (Includes in any file or folder). The
/// folder is deleted only once Apache has restarted without it; otherwise
/// the rollback puts it and the lines back.
fn remove_install_files(
    root: &Path,
    work_root: &Path,
    hosts_file: &Path,
    state: &mut HttpsState,
    control: &dyn ApacheControl,
) -> Result<usize> {
    let crt = config_path(root, SERVER_CRT);
    let key = config_path(root, SERVER_KEY);
    let conf_files: Vec<PathBuf> = apache_conf::SSL_CONFIGS
        .iter()
        .map(|rel| root.join("apache").join("conf").join(rel))
        .filter(|p| p.is_file())
        .collect();
    let transaction = crate::local_config::Transaction::begin_without_hosts(
        root, work_root, hosts_file, control,
    )?;
    let mut restored_lines = 0;
    let result = (|| -> Result<()> {
        for path in &conf_files {
            let (text, n) = apache_conf::restore(&std::fs::read_to_string(path)?, &crt, &key);
            if n > 0 {
                crate::safety_io::atomic_write(path, text.as_bytes())?;
                restored_lines += n;
            }
        }
        set_certificates_aside(root)?;
        crate::jobs::report_progress("Checking Apache's configuration");
        control.config_test().map_err(|e| {
            MigrateError::GateBlocked(format!(
                "Apache's configuration still uses the certificate in {} once this tool's lines are restored \
                 (probably in an included file). Point those lines at another certificate or delete them, then \
                 remove again. Apache's check: {e}",
                cert_dir(root).display()
            ))
        })?;
        crate::jobs::report_progress(&format!("Restarting {}", control.describe()));
        control.stop()?;
        control.start()?;
        match std::fs::remove_dir_all(cert_aside_dir(root)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            result => result?,
        }
        state.removal_pending = true;
        save_state(work_root, state)?;
        transaction.commit()
    })();
    if let Err(e) = result {
        return Err(crate::local_config::failed_change(
            e,
            transaction.rollback(control),
        ));
    }
    Ok(restored_lines)
}

/// Puts the config lines back, restarts Apache, removes the authority from
/// Windows and deletes the certificate files.
pub fn remove(
    xampp_root: Option<&Path>,
    work_root: &Path,
    allow_production_writes: bool,
) -> Result<RemoveReport> {
    let previous = checked_state(work_root)?;
    // Apache's side is already undone; only Windows' trust is left. That
    // needs only the recorded authority, so it works after the install was
    // moved or removed.
    if previous.as_ref().is_some_and(|s| s.removal_pending) {
        return finish_pending_removal(work_root);
    }
    let root = resolve_root(xampp_root.or(previous.as_ref().map(|s| s.xampp_root.as_path())))?;
    let control = crate::php_update::switch::apache_control_for(
        &root,
        allow_production_writes,
        "Removing Local HTTPS",
    )?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(work_root)?;
    let hosts_file = crate::local_sites::hosts::system_path();
    let _hosts = crate::safety_io::operation_lock(&hosts_file)?;
    crate::local_config::recover(&root, work_root, &hosts_file, control.as_ref())?;
    let mut state = checked_state(work_root)?.ok_or_else(|| {
        MigrateError::GateBlocked("this tool hasn't set up a certificate to remove".into())
    })?;
    if crate::safety_io::normalized(&root)? != crate::safety_io::normalized(&state.xampp_root)? {
        return Err(MigrateError::GateBlocked(format!(
            "the certificate was set up for {}, not {}",
            state.xampp_root.display(),
            root.display()
        )));
    }
    if state.scope == TrustScope::AllUsers
        || state
            .retired_authorities
            .iter()
            .any(|a| a.scope == TrustScope::AllUsers)
    {
        crate::elevation::require_elevated("Removing a certificate trusted for every account")?;
    }
    ensure_no_local_site_certificate_dependencies(&root)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(work_root, "removing HTTPS")?;
    // Removing only takes out what this work folder set up.
    crate::install_registry::claim(&root, work_root, crate::install_registry::Scope::Upgrade)?;

    let crt = config_path(&root, SERVER_CRT);
    let key = config_path(&root, SERVER_KEY);
    let conf_files: Vec<PathBuf> = apache_conf::SSL_CONFIGS
        .iter()
        .map(|rel| root.join("apache").join("conf").join(rel))
        .filter(|p| p.is_file())
        .collect();
    let mut restored_lines = 0;
    if !state.removal_pending {
        // Before anything changes: once the marked lines are restored, nothing
        // else under apache\conf may still name the files about to be deleted.
        // Configs elsewhere (any Include) are caught by Apache's own check
        // with the folder set aside, in remove_install_files.
        let restored: Vec<(PathBuf, String)> = conf_files
            .iter()
            .map(|path| {
                Ok((
                    path.clone(),
                    apache_conf::restore(&std::fs::read_to_string(path)?, &crt, &key).0,
                ))
            })
            .collect::<Result<_>>()?;
        ensure_no_unmarked_certificate_references(&root, &restored)?;
        restored_lines =
            remove_install_files(&root, work_root, &hosts_file, &mut state, control.as_ref())?;
    }
    let (untrusted, trust_error, archived) =
        match finish_removal(work_root, &mut state, |scope, der| {
            current_user_is_desktop_account(
                scope,
                "Removing the certificate from your Windows account",
            )?;
            store::remove(scope, store::ROOT_STORE, der).map(|_| ())
        }) {
            Ok(archived) => (true, None, Some(archived)),
            Err(e) => (
                false,
                Some(format!(
                    "{e}. Removal is still recorded; open Local HTTPS and retry Remove."
                )),
                None,
            ),
        };
    Ok(RemoveReport {
        restored_lines,
        was_trusted: state.trusted,
        untrusted,
        trust_error,
        state_archived_to: archived,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_certificate_close_to_expiry_or_expired_is_pointed_out() {
        let now = Utc::now();
        assert!(expiry_warning(now + chrono::Duration::days(200), now).is_none());
        let soon = expiry_warning(
            now + chrono::Duration::days(10) + chrono::Duration::hours(1),
            now,
        )
        .unwrap();
        assert!(
            soon.contains("in 10 days") && soon.contains("renew"),
            "{soon}"
        );
        let expired = expiry_warning(now - chrono::Duration::days(1), now).unwrap();
        assert!(
            expired.contains("expired") && expired.contains("browsers refuse it"),
            "{expired}"
        );
    }

    use super::*;

    #[test]
    fn unmarked_lines_using_the_certificate_block_removal_before_any_change() {
        let root = std::env::temp_dir().join(format!(
            "xampp-https-unmarked-{:016x}",
            rand::random::<u64>()
        ));
        let extra = root.join("apache/conf/extra");
        std::fs::create_dir_all(&extra).unwrap();
        std::fs::create_dir_all(cert_dir(&root)).unwrap();
        let (crt, key) = certificate_files(&root);
        let marked = extra.join("httpd-ssl.conf");
        std::fs::write(&marked, "SSLCertificateFile \"conf/ssl.crt/server.crt\"\n").unwrap();
        std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 80\n").unwrap();
        // What remove restores the marked file to: no reference left.
        let restored = vec![(
            marked.clone(),
            "SSLCertificateFile \"conf/ssl.crt/server.crt\"\n".to_string(),
        )];
        ensure_no_unmarked_certificate_references(&root, &restored).unwrap();
        // A copied vhost without the marker.
        let copied = extra.join("my-shop-ssl.conf");
        std::fs::write(&copied, format!("<VirtualHost *:443>\nSSLCertificateFile \"{crt}\"\nSSLCertificateKeyFile \"{}\"\n</VirtualHost>\n", key.replace('/', "\\"))).unwrap();
        let refused = ensure_no_unmarked_certificate_references(&root, &restored)
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("my-shop-ssl.conf")
                && refused.contains("nothing was changed")
                && refused.contains("whether or not Apache loads it"),
            "{refused}"
        );
        // Relative to ServerRoot counts too.
        std::fs::write(
            &copied,
            format!("SSLCertificateFile \"conf/{CERT_DIR}/{SERVER_CRT}\"\n"),
        )
        .unwrap();
        assert!(ensure_no_unmarked_certificate_references(&root, &restored).is_err());
        // The certificate folder's own files aren't configs that use it.
        std::fs::remove_file(&copied).unwrap();
        std::fs::write(cert_dir(&root).join("openssl.conf"), format!("x={crt}\n")).unwrap();
        ensure_no_unmarked_certificate_references(&root, &restored).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `httpd -t` as far as certificates go: every loaded config's
    /// SSLCertificate(Key)File must exist. Tracks stops and starts.
    #[derive(Default)]
    struct CertCheckingApache {
        root: PathBuf,
        loaded: Vec<PathBuf>,
        stops: std::cell::Cell<usize>,
        starts: std::cell::Cell<usize>,
        fail_start: std::cell::Cell<bool>,
    }
    impl ApacheControl for CertCheckingApache {
        fn stop(&self) -> Result<()> {
            self.stops.set(self.stops.get() + 1);
            Ok(())
        }
        fn start(&self) -> Result<()> {
            if self.fail_start.get() {
                return Err(MigrateError::Other("injected start failure".into()));
            }
            self.starts.set(self.starts.get() + 1);
            Ok(())
        }
        fn running(&self) -> Result<bool> {
            Ok(true)
        }
        fn config_test(&self) -> Result<()> {
            for file in &self.loaded {
                let Ok(text) = std::fs::read_to_string(file) else {
                    continue;
                };
                for line in text.lines() {
                    let mut words = line.split_whitespace();
                    let directive = words.next().unwrap_or_default().to_ascii_lowercase();
                    if directive != "sslcertificatefile" && directive != "sslcertificatekeyfile" {
                        continue;
                    }
                    let value = words.next().unwrap_or_default().trim_matches('"');
                    if !resolve_config_path(&self.root, value).is_file() {
                        return Err(MigrateError::Other(format!(
                            "{directive}: file '{value}' does not exist or is empty"
                        )));
                    }
                }
            }
            Ok(())
        }
        fn describe(&self) -> String {
            "fixture Apache".into()
        }
    }

    struct RemovalFixture {
        base: PathBuf,
        root: PathBuf,
        work: PathBuf,
        hosts: PathBuf,
        state: HttpsState,
        /// An unmarked config Apache loads, which also uses the certificate.
        user: PathBuf,
    }
    impl RemovalFixture {
        /// An install whose httpd-ssl.conf this tool pointed at its
        /// certificate, plus an unmarked user config that also uses it.
        fn new(user_config: impl FnOnce(&Path, &Path) -> PathBuf) -> Self {
            let base =
                std::env::temp_dir().join(format!("https-remove-{:016x}", rand::random::<u64>()));
            let root = base.join("xampp");
            let user_config = &user_config(&base, &root);
            let work = base.join("work");
            let hosts = base.join("hosts");
            std::fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
            std::fs::create_dir_all(cert_dir(&root)).unwrap();
            std::fs::create_dir_all(&work).unwrap();
            for file in [SERVER_CRT, SERVER_KEY, CA_CRT] {
                std::fs::write(cert_dir(&root).join(file), file).unwrap();
            }
            let (crt, key) = certificate_files(&root);
            use apache_conf::WAS_MARKER;
            std::fs::create_dir_all(root.join("apache/conf/ssl.crt")).unwrap();
            std::fs::create_dir_all(root.join("apache/conf/ssl.key")).unwrap();
            std::fs::write(root.join("apache/conf/ssl.crt/server.crt"), "vendor").unwrap();
            std::fs::write(root.join("apache/conf/ssl.key/server.key"), "vendor").unwrap();
            std::fs::write(
                root.join("apache/conf/extra/httpd-ssl.conf"),
                format!(
                    "{WAS_MARKER}SSLCertificateFile \"conf/ssl.crt/server.crt\"\nSSLCertificateFile \"{crt}\"\n\
                     {WAS_MARKER}SSLCertificateKeyFile \"conf/ssl.key/server.key\"\nSSLCertificateKeyFile \"{key}\"\n"
                ),
            )
            .unwrap();
            std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 80\n").unwrap();
            std::fs::create_dir_all(user_config.parent().unwrap()).unwrap();
            std::fs::write(
                user_config,
                format!("<VirtualHost *:443>\nSSLCertificateFile \"{crt}\"\nSSLCertificateKeyFile \"{key}\"\n</VirtualHost>\n"),
            )
            .unwrap();
            let (authority_der, _) = fixture_authority();
            let state = HttpsState {
                xampp_root: root.clone(),
                names: vec!["localhost".into()],
                scope: TrustScope::CurrentUser,
                trusted: true,
                https_port: 443,
                authority_der,
                authority_sha256: "fixture".into(),
                server_sha256: "fixture".into(),
                not_after: Utc::now(),
                applied_at: Utc::now(),
                removal_pending: false,
                retired_authorities: vec![],
            };
            save_state(&work, &state).unwrap();
            Self {
                base,
                root,
                work,
                hosts,
                state,
                user: user_config.to_owned(),
            }
        }
        fn apache(&self) -> CertCheckingApache {
            CertCheckingApache {
                root: self.root.clone(),
                loaded: vec![
                    self.root.join("apache/conf/httpd.conf"),
                    self.root.join("apache/conf/extra/httpd-ssl.conf"),
                    self.user.clone(),
                ],
                ..Default::default()
            }
        }
        fn certificates_intact(&self) -> bool {
            [SERVER_CRT, SERVER_KEY, CA_CRT].iter().all(|f| {
                std::fs::read_to_string(cert_dir(&self.root).join(f)).is_ok_and(|t| t == *f)
            }) && !cert_aside_dir(&self.root).exists()
        }
    }
    impl Drop for RemovalFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn removal_keeps_certificates_an_included_config_outside_the_scan_still_uses() {
        let places: [fn(&Path, &Path) -> PathBuf; 2] = [
            // Not `.conf`, under apache\conf: the file scan skips it.
            |_, root| root.join("apache/conf/extra/custom-tls.inc"),
            // Included from outside the install.
            |base, _| base.join("project-config/tls.conf"),
        ];
        for place in places {
            let f = RemovalFixture::new(place);
            let ssl = f.root.join("apache/conf/extra/httpd-ssl.conf");
            let ssl_before = std::fs::read_to_string(&ssl).unwrap();
            let restored = vec![(
                ssl.clone(),
                apache_conf::restore(
                    &ssl_before,
                    &certificate_files(&f.root).0,
                    &certificate_files(&f.root).1,
                )
                .0,
            )];
            // The file scan can't see it...
            ensure_no_unmarked_certificate_references(&f.root, &restored).unwrap();
            // ...but Apache's own check, with the folder set aside, does.
            let apache = f.apache();
            let mut state = f.state.clone();
            let refused = remove_install_files(&f.root, &f.work, &f.hosts, &mut state, &apache)
                .unwrap_err()
                .to_string();
            assert!(
                refused.contains("still uses the certificate") && refused.contains("were restored"),
                "{refused}"
            );
            assert_eq!(apache.stops.get(), 1, "only the rollback's restart");
            assert!(f.certificates_intact(), "{}", f.user.display());
            assert_eq!(std::fs::read_to_string(&ssl).unwrap(), ssl_before);
            assert!(!crate::local_config::pending(&f.work));
            assert!(!checked_state(&f.work).unwrap().unwrap().removal_pending);
        }
    }

    #[test]
    fn removal_deletes_the_certificates_only_after_apache_restarts_without_them() {
        let f = RemovalFixture::new(|_, root| root.join("apache/conf/extra/custom-tls.inc"));
        // The user's config points at XAMPP's own certificate instead.
        std::fs::write(&f.user, "SSLCertificateFile \"conf/ssl.crt/server.crt\"\n").unwrap();
        // A start failure: rolled back, certificates and lines put back.
        let apache = f.apache();
        apache.fail_start.set(true);
        let mut state = f.state.clone();
        assert!(remove_install_files(&f.root, &f.work, &f.hosts, &mut state, &apache).is_err());
        assert!(f.certificates_intact());
        assert!(!crate::local_config::pending(&f.work));
        // Success: lines restored, folder gone, trust removal recorded.
        let apache = f.apache();
        let mut state = f.state.clone();
        let restored =
            remove_install_files(&f.root, &f.work, &f.hosts, &mut state, &apache).unwrap();
        assert_eq!(restored, 2);
        assert!(!cert_dir(&f.root).exists() && !cert_aside_dir(&f.root).exists());
        assert!(checked_state(&f.work).unwrap().unwrap().removal_pending);
        assert!(!crate::local_config::pending(&f.work));
        assert_eq!(apache.starts.get(), 1);
    }

    #[test]
    fn an_interrupted_removal_gets_its_certificates_back_at_recovery() {
        let f = RemovalFixture::new(|_, root| root.join("apache/conf/extra/custom-tls.inc"));
        let apache = f.apache();
        for partly_written_back in [false, true] {
            let transaction = crate::local_config::Transaction::begin_without_hosts(
                &f.root, &f.work, &f.hosts, &apache,
            )
            .unwrap();
            set_certificates_aside(&f.root).unwrap();
            assert!(!cert_dir(&f.root).exists() && cert_aside_dir(&f.root).is_dir());
            if partly_written_back {
                std::fs::create_dir_all(cert_dir(&f.root)).unwrap();
                std::fs::write(cert_dir(&f.root).join(SERVER_CRT), SERVER_CRT).unwrap();
            }
            drop(transaction); // The process dies here.
            assert!(
                crate::local_config::restore_pending(&f.root, &f.work, &f.hosts, &apache).unwrap()
            );
            assert!(f.certificates_intact());
        }
    }

    #[test]
    fn an_unreadable_or_undecodable_apache_config_is_never_read_as_empty() {
        let root = std::env::temp_dir().join(format!(
            "xampp-https-undecodable-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
        assert!(
            read_conf(&root, "extra/httpd-ssl.conf").unwrap().is_none(),
            "missing is just absent"
        );
        std::fs::write(
            root.join("apache/conf/httpd.conf"),
            "LoadModule ssl_module modules/mod_ssl.so\nInclude conf/extra/httpd-ssl.conf\n",
        )
        .unwrap();
        std::fs::write(
            root.join("apache/conf/extra/httpd-ssl.conf"),
            b"Listen 443\n# caf\xe9\n<VirtualHost _default_:443>\n",
        )
        .unwrap();
        assert!(read_conf(&root, "extra/httpd-ssl.conf")
            .unwrap_err()
            .to_string()
            .contains("isn't UTF-8"));
        assert!(
            all_vhosts(&root).is_err(),
            "its virtual hosts can't be listed as none"
        );
        assert!(
            blockers(&root).iter().any(|b| b.contains("isn't UTF-8")),
            "{:?}",
            blockers(&root)
        );
        std::fs::write(
            root.join("apache/conf/extra/httpd-ssl.conf"),
            "Listen 443\n",
        )
        .unwrap();
        assert!(blockers(&root).is_empty(), "{:?}", blockers(&root));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_renewal_must_keep_the_names_https_local_domains_use() {
        use crate::local_sites::conf::{self, CertFiles, Ports, Site};
        let root =
            std::env::temp_dir().join(format!("xampp-https-renew-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
        ensure_names_cover_local_sites(&root, &["localhost".into()]).unwrap();
        let (crt, key) = certificate_files(&root);
        let site = Site {
            domain: "shop.test".into(),
            folder: root.join("htdocs/shop"),
            https: true,
            path_prefixes: Vec::new(),
            local_only: false,
            added_at: Utc::now(),
        };
        let text = conf::sites_conf(
            &[site],
            &Ports {
                http: 80,
                https: Some(443),
            },
            Some(&CertFiles { crt, key }),
            &root.join("htdocs"),
            false,
        )
        .unwrap();
        std::fs::write(root.join("apache/conf").join(conf::SITES_CONF), text).unwrap();
        let refused = ensure_names_cover_local_sites(&root, &["localhost".into()])
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("shop.test") && refused.contains("Nothing was changed"),
            "{refused}"
        );
        ensure_names_cover_local_sites(&root, &["localhost".into(), "SHOP.test".into()]).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A real authority from this tool: the store calls only accept those.
    fn fixture_authority() -> (String, Vec<u8>) {
        let der = cert::issue(&["localhost".to_string()], "fixture")
            .unwrap()
            .ca_der;
        (hex::encode(&der), der)
    }

    /// Audit 2026-11-06: a rewritten local-https.json must not get a foreign
    /// root trusted for every account, nor a real root removed.
    #[test]
    fn a_planted_authority_never_reaches_windows_trust() {
        let work =
            std::env::temp_dir().join(format!("https-planted-{:016x}", rand::random::<u64>()));
        let planted = hex::encode(
            cert::issue(&["shop.com.au".to_string()], "planted")
                .unwrap()
                .ca_der,
        );
        let (ours, _) = fixture_authority();
        let mut state = HttpsState {
            xampp_root: work.join("xampp"),
            names: vec!["localhost".into()],
            scope: TrustScope::AllUsers,
            trusted: false,
            https_port: 443,
            authority_der: planted.clone(),
            authority_sha256: "fixture".into(),
            server_sha256: "fixture".into(),
            not_after: Utc::now(),
            applied_at: Utc::now(),
            removal_pending: false,
            retired_authorities: vec![],
        };
        save_state(&work, &state).unwrap();
        let calls = std::cell::Cell::new(0);
        let err = trust_with(
            &work,
            TrustScope::CurrentUser,
            |_, _| {
                calls.set(calls.get() + 1);
                Ok(())
            },
            |_, _| {
                calls.set(calls.get() + 1);
                Ok(())
            },
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("isn't a local authority made by this tool"),
            "{err}"
        );
        state.authority_der = ours;
        state.removal_pending = true;
        state.retired_authorities = vec![RetiredAuthority {
            scope: TrustScope::AllUsers,
            der: planted,
        }];
        save_state(&work, &state).unwrap();
        assert!(finish_removal(&work, &mut state, |_, _| {
            calls.set(calls.get() + 1);
            Ok(())
        })
        .is_err());
        assert_eq!(
            calls.get(),
            1,
            "only this tool's own authority was removed; the planted one was refused"
        );
        assert!(
            load_state(&work).is_some_and(|s| s.retired_authorities.len() == 1),
            "kept for a person to look at"
        );

        // Audit 2026-11-07: limited to `com`, a whole public domain, is not
        // local; an older one-word authority is removable but not trusted.
        for names in [
            vec!["com".to_string()],
            vec!["localhost".to_string(), "nas".to_string()],
        ] {
            state.authority_der = hex::encode(cert::issue(&names, "planted").unwrap().ca_der);
            state.removal_pending = false;
            state.retired_authorities.clear();
            save_state(&work, &state).unwrap();
            let added = std::cell::Cell::new(false);
            let err = trust_with(
                &work,
                TrustScope::CurrentUser,
                |_, _| {
                    added.set(true);
                    Ok(())
                },
                |_, _| Ok(()),
            )
            .unwrap_err()
            .to_string();
            assert!(
                err.contains("aren't local") && !added.get(),
                "{names:?}: {err}"
            );
            assert!(
                state.authority().is_ok(),
                "{names:?} can still be identified for removal"
            );
        }
        let _ = std::fs::remove_dir_all(work);
    }

    #[test]
    fn a_declined_old_authority_removal_still_reports_the_new_one_as_trusted() {
        let work =
            std::env::temp_dir().join(format!("https-declined-{:016x}", rand::random::<u64>()));
        let ((new_hex, new_der), (old_hex, _)) = (fixture_authority(), fixture_authority());
        let state = HttpsState {
            xampp_root: work.join("xampp"),
            names: vec!["localhost".into()],
            scope: TrustScope::CurrentUser,
            trusted: false,
            https_port: 443,
            authority_der: new_hex,
            authority_sha256: "fixture".into(),
            server_sha256: "fixture".into(),
            not_after: Utc::now(),
            applied_at: Utc::now(),
            removal_pending: false,
            retired_authorities: vec![RetiredAuthority {
                scope: TrustScope::CurrentUser,
                der: old_hex,
            }],
        };
        save_state(&work, &state).unwrap();
        let mut added = Vec::new();
        let (trusted, old) = trust_with(
            &work,
            TrustScope::CurrentUser,
            |_, der| {
                added.push(der.to_vec());
                Ok(())
            },
            |_, _| {
                Err(MigrateError::GateBlocked(
                    "Windows asked whether to remove the certificate and the answer was No".into(),
                ))
            },
        )
        .unwrap();
        assert_eq!(added, vec![new_der]);
        assert!(trusted.trusted, "the new authority is trusted");
        assert!(
            old.as_deref()
                .is_some_and(|o| o.contains("still trusted") && o.contains("answer was No")),
            "{old:?}"
        );
        let saved = load_state(&work).unwrap();
        assert!(
            saved.trusted && saved.retired_authorities.len() == 1,
            "the old one stays recorded for a retry"
        );
        // A failure to trust the new one is still an error.
        assert!(trust_with(
            &work,
            TrustScope::CurrentUser,
            |_, _| Err(MigrateError::Other("denied".into())),
            |_, _| Ok(())
        )
        .is_err());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn pending_trust_cleanup_finishes_after_the_install_is_gone() {
        let work =
            std::env::temp_dir().join(format!("https-gone-install-{:016x}", rand::random::<u64>()));
        let (hex_der, der) = fixture_authority();
        let state = HttpsState {
            xampp_root: work.join("xampp-that-was-deleted"),
            names: vec!["localhost".into()],
            scope: TrustScope::CurrentUser,
            trusted: true,
            https_port: 443,
            authority_der: hex_der,
            authority_sha256: "fixture".into(),
            server_sha256: "fixture".into(),
            not_after: Utc::now(),
            applied_at: Utc::now(),
            removal_pending: true,
            retired_authorities: vec![],
        };
        save_state(&work, &state).unwrap();
        let mut removed = Vec::new();
        let report = finish_pending_removal_with(&work, |_, der| {
            removed.push(der.to_vec());
            Ok(())
        })
        .unwrap();
        assert!(report.untrusted && report.state_archived_to.is_some());
        assert_eq!(removed, vec![der]);
        assert!(load_state(&work).is_none());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_damaged_authority_record_never_counts_as_removed() {
        let work =
            std::env::temp_dir().join(format!("https-bad-der-{:016x}", rand::random::<u64>()));
        let mut state = HttpsState {
            xampp_root: work.join("xampp"),
            names: vec!["localhost".into()],
            scope: TrustScope::CurrentUser,
            trusted: true,
            https_port: 443,
            authority_der: "not hex".into(),
            authority_sha256: "fixture".into(),
            server_sha256: "fixture".into(),
            not_after: Utc::now(),
            applied_at: Utc::now(),
            removal_pending: true,
            retired_authorities: vec![],
        };
        save_state(&work, &state).unwrap();
        let mut calls = 0;
        assert!(finish_removal(&work, &mut state, |_, _| {
            calls += 1;
            Ok(())
        })
        .is_err());
        assert_eq!(calls, 0, "nothing is 'removed' for an unreadable identity");
        assert!(
            load_state(&work).is_some_and(|s| s.removal_pending),
            "state kept for manual cleanup"
        );
        state.authority_der = String::new();
        assert!(state.authority().is_err(), "empty");
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn failed_trust_cleanup_survives_reload_and_can_be_retried_without_apache() {
        let work =
            std::env::temp_dir().join(format!("https-cleanup-{:016x}", rand::random::<u64>()));
        let ((current_hex, current), (retired_hex, retired)) =
            (fixture_authority(), fixture_authority());
        let mut state = HttpsState {
            xampp_root: work.join("xampp"),
            names: vec!["localhost".into()],
            scope: TrustScope::CurrentUser,
            trusted: true,
            https_port: 443,
            authority_der: current_hex.clone(),
            authority_sha256: "fixture".into(),
            server_sha256: "fixture".into(),
            not_after: Utc::now(),
            applied_at: Utc::now(),
            removal_pending: true,
            retired_authorities: vec![RetiredAuthority {
                scope: TrustScope::AllUsers,
                der: retired_hex,
            }],
        };
        save_state(&work, &state).unwrap();
        assert!(
            finish_removal(&work, &mut state, |_, _| Err(MigrateError::Other(
                "injected store denial".into()
            )))
            .is_err()
        );
        let mut reloaded = load_state(&work).unwrap();
        assert!(reloaded.removal_pending);
        assert_eq!(reloaded.authority_der, current_hex);
        assert_eq!(reloaded.retired_authorities.len(), 1);
        let mut removed = Vec::new();
        let archive = finish_removal(&work, &mut reloaded, |scope, der| {
            removed.push((scope, der.to_vec()));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            removed,
            vec![
                (TrustScope::CurrentUser, current),
                (TrustScope::AllUsers, retired)
            ]
        );
        assert!(archive.is_file());
        assert!(load_state(&work).is_none());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_certificate_apache_no_longer_uses_is_out_of_date() {
        let root =
            std::env::temp_dir().join(format!("xampp-https-in-use-{:016x}", rand::random::<u64>()));
        let ours = "<VirtualHost _default_:443>\nSSLEngine on\nSSLCertificateFile \"conf/xampp-toolbox-https/server.crt\"\n</VirtualHost>\n";
        let stock = "<VirtualHost _default_:443>\nSSLEngine on\nSSLCertificateFile \"conf/ssl.crt/server.crt\"\n</VirtualHost>\n";
        let ours = apache_conf::vhosts("extra/httpd-ssl.conf", ours);
        let stock = apache_conf::vhosts("extra/httpd-ssl.conf", stock);
        assert!(
            !certificate_in_use(&root, &ours),
            "no certificate files yet"
        );
        std::fs::create_dir_all(cert_dir(&root)).unwrap();
        std::fs::write(cert_dir(&root).join(SERVER_CRT), "crt").unwrap();
        std::fs::write(cert_dir(&root).join(SERVER_KEY), "key").unwrap();
        assert!(certificate_in_use(&root, &ours));
        assert!(
            !certificate_in_use(&root, &stock),
            "the stock config replaced ours"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn names_are_checked_and_tidied() {
        let n = |v: &[&str]| clean_names(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            n(&["LocalHost", " localhost ", "*.Site.test", "::1"]).unwrap(),
            ["localhost", "*.site.test", "::1"]
        );
        assert!(n(&[]).is_err());
        assert!(n(&["bad name"]).is_err());
        assert!(n(&["-bad.test"]).is_err());
        assert!(n(&["a.*.test"]).is_err());
        assert!(n(&["*"]).is_err());
        assert!(n(&["*.localhost"])
            .unwrap_err()
            .to_string()
            .contains("e.g. site.localhost"));
    }

    /// Audit 2026-11-06: Set up accepted real domains and public IPs (the GUI
    /// only warned), putting them in the trusted authority's constraints.
    #[test]
    fn only_local_names_can_be_certified() {
        let v = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(require_local_names(&v(&[
            "localhost",
            "127.0.0.1",
            "::1",
            "mysite.test",
            "*.app.localhost",
            "nas.lan"
        ]))
        .is_ok());
        // Audit 2026-11-07: a one-word name becomes a whole-TLD name limit.
        for public in [
            "shop.com.au",
            "8.8.8.8",
            "192.168.1.10",
            "example.com",
            "nas",
            "com",
        ] {
            let err = require_local_names(&v(&["localhost", public]))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains(public) && err.contains("nothing was changed"),
                "{err}"
            );
        }
        let root =
            std::env::temp_dir().join(format!("xampp-https-public-{:016x}", rand::random::<u64>()));
        assert!(
            plan(Some(&root), &v(&["shop.com.au"])).is_err(),
            "the preview refuses it before anything else"
        );
    }

    #[test]
    fn reads_openssl_output() {
        let text = "subject=CN = localhost\nissuer=CN = localhost\nnotAfter=Nov  8 23:48:47 2019 GMT\n\
                    Certificate will expire\nX509v3 Subject Alternative Name: \n    DNS:localhost, IP Address:127.0.0.1\n";
        let info = parse_x509_text(text);
        assert_eq!(info.subject, "CN = localhost");
        assert!(info.expired);
        assert_eq!(info.names, ["localhost", "127.0.0.1"]);
        assert!(!parse_x509_text("notAfter=x\nCertificate will not expire\n").expired);
    }

    #[test]
    fn resolve_install_root_rejects_stale_state_root() {
        let work =
            std::env::temp_dir().join(format!("xampp-https-root-{:016x}", rand::random::<u64>()));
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
            &HttpsState {
                xampp_root: old.clone(),
                names: vec!["localhost".into()],
                scope: TrustScope::CurrentUser,
                trusted: false,
                https_port: 443,
                authority_der: String::new(),
                authority_sha256: String::new(),
                server_sha256: String::new(),
                not_after: chrono::Utc::now(),
                applied_at: chrono::Utc::now(),
                removal_pending: false,
                retired_authorities: Vec::new(),
            },
        )
        .unwrap();
        let err = resolve_install_root(&work, Some(&new)).unwrap_err();
        assert!(err.to_string().contains("Local HTTPS"), "{err}");
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn suggests_defaults_then_site_names() {
        let v = apache_conf::vhosts(
            "extra/httpd-vhosts.conf",
            "<VirtualHost *:80>\nServerName shop.test\nServerAlias www.shop.com.au localhost *.localhost\n</VirtualHost>\n",
        );
        let names = name_choices(&v);
        let find = |n: &str| names.iter().find(|c| c.name == n).unwrap();
        assert_eq!(
            names.len(),
            5,
            "defaults, then shop.test and www.shop.com.au; not *.localhost"
        );
        assert!(find("shop.test").local);
        assert!(!find("www.shop.com.au").local);
        assert_eq!(find("localhost").source, "always offered");
    }

    #[test]
    fn generated_https_local_domains_block_certificate_removal_until_removed() {
        use crate::local_sites::conf::{self, CertFiles, Ports, Site};
        let root = std::env::temp_dir().join(format!(
            "xampp-https-dependency-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
        std::fs::create_dir_all(cert_dir(&root)).unwrap();
        std::fs::write(cert_dir(&root).join(SERVER_CRT), b"certificate").unwrap();
        std::fs::write(cert_dir(&root).join(SERVER_KEY), b"key").unwrap();
        let (crt, key) = certificate_files(&root);
        let site = Site {
            domain: "shop.test".into(),
            folder: root.join("htdocs/shop"),
            https: true,
            path_prefixes: Vec::new(),
            local_only: false,
            added_at: Utc::now(),
        };
        let generated = conf::sites_conf(
            &[site],
            &Ports {
                http: 80,
                https: Some(443),
            },
            Some(&CertFiles { crt, key }),
            &root.join("htdocs"),
            false,
        )
        .unwrap();
        let config = root.join("apache/conf").join(conf::SITES_CONF);
        std::fs::write(&config, &generated).unwrap();
        assert!(ensure_no_local_site_certificate_dependencies(&root)
            .unwrap_err()
            .to_string()
            .contains("Local domains still uses"));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), generated);
        assert!(cert_dir(&root).join(SERVER_CRT).is_file());
        // Inspect actual config even when local-sites.json is absent.
        assert!(!root.join(crate::local_sites::STATE_FILE).exists());
        std::fs::remove_file(config).unwrap();
        ensure_no_local_site_certificate_dependencies(&root).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_full_upgrade_preview_keeps_the_certificate_and_its_hosts() {
        let base =
            std::env::temp_dir().join(format!("xampp-https-carry-{:016x}", rand::random::<u64>()));
        let (prod, preview) = (base.join("xampp"), base.join("preview"));
        let stock = "Listen 443\n<VirtualHost _default_:443>\nServerName www.example.com:443\nSSLEngine on\n\
                     SSLCertificateFile \"conf/ssl.crt/server.crt\"\nSSLCertificateKeyFile \"conf/ssl.key/server.key\"\n</VirtualHost>\n\
                     <VirtualHost *:443>\nServerName other.test\nSSLEngine on\nSSLCertificateFile \"conf/other.crt\"\n</VirtualHost>\n";
        for root in [&prod, &preview] {
            std::fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
            std::fs::write(root.join("apache/conf/extra/httpd-ssl.conf"), stock).unwrap();
        }
        assert!(
            carry_into_preview(&prod, &preview).unwrap().is_empty(),
            "nothing set up, nothing carried"
        );

        std::fs::create_dir_all(cert_dir(&prod)).unwrap();
        for file in [SERVER_CRT, SERVER_KEY, CA_CRT] {
            std::fs::write(cert_dir(&prod).join(file), file).unwrap();
        }
        let (crt, key) = certificate_files(&prod);
        let ours = apache_conf::point_at(stock, &[2], &crt, &key);
        std::fs::write(prod.join("apache/conf/extra/httpd-ssl.conf"), &ours).unwrap();

        let carried = carry_into_preview(&prod, &preview).unwrap();
        assert!(
            carried.iter().any(|c| c.ends_with("httpd-ssl.conf")),
            "{carried:?}"
        );
        for file in [SERVER_CRT, SERVER_KEY, CA_CRT] {
            assert_eq!(
                std::fs::read_to_string(cert_dir(&preview).join(file)).unwrap(),
                file
            );
        }
        let text = read_conf(&preview, "extra/httpd-ssl.conf")
            .unwrap()
            .unwrap();
        let hosts = apache_conf::vhosts("extra/httpd-ssl.conf", &text);
        assert_eq!(
            hosts[0].certificate.as_deref(),
            Some(crt.as_str()),
            "points at production's certificate path"
        );
        assert_eq!(
            hosts[1].certificate.as_deref(),
            Some("conf/other.crt"),
            "a host that didn't use it is left alone"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    fn probable_xampp(root: &Path) {
        for rel in ["apache/conf", "mysql", "php", "htdocs"] {
            std::fs::create_dir_all(root.join(rel)).unwrap();
        }
        std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 80\n").unwrap();
    }

    fn recorded_for(root: &Path) -> HttpsState {
        HttpsState {
            xampp_root: root.to_path_buf(),
            names: vec!["localhost".into()],
            scope: TrustScope::CurrentUser,
            trusted: true,
            https_port: 443,
            authority_der: "00".into(),
            authority_sha256: "x".into(),
            server_sha256: "x".into(),
            not_after: chrono::Utc::now(),
            applied_at: chrono::Utc::now(),
            removal_pending: false,
            retired_authorities: Vec::new(),
        }
    }

    #[test]
    fn another_install_cannot_take_over_a_work_folders_https_setup() {
        let base = std::env::temp_dir().join(format!(
            "xampp-https-takeover-{:016x}",
            rand::random::<u64>()
        ));
        let (a, b, work) = (base.join("a"), base.join("b"), base.join("work"));
        probable_xampp(&a);
        probable_xampp(&b);
        std::fs::create_dir_all(&work).unwrap();
        save_state(&work, &recorded_for(&a)).unwrap();
        let before = std::fs::read(state_path(&work)).unwrap();
        let refused = apply(ApplyOptions {
            xampp_root: Some(&b),
            work_root: &work,
            names: vec!["localhost".into()],
            scope: TrustScope::CurrentUser,
            allow_production_writes: true,
            skip_trust: true,
            verify_served: false,
        })
        .unwrap_err()
        .to_string();
        assert!(
            refused.contains("was set up for") && refused.contains("Local HTTPS"),
            "{refused}"
        );
        assert!(
            !cert_dir(&b).exists(),
            "nothing was written to the other install"
        );
        assert_eq!(
            std::fs::read(state_path(&work)).unwrap(),
            before,
            "the record is untouched"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn an_unauthorized_https_change_says_it_is_about_https_not_php() {
        let base =
            std::env::temp_dir().join(format!("xampp-https-auth-{:016x}", rand::random::<u64>()));
        let (root, work) = (base.join("xampp"), base.join("work"));
        probable_xampp(&root);
        std::fs::create_dir_all(&work).unwrap();
        let apply_refused = apply(ApplyOptions {
            xampp_root: Some(&root),
            work_root: &work,
            names: vec!["localhost".into()],
            scope: TrustScope::CurrentUser,
            allow_production_writes: false,
            skip_trust: true,
            verify_served: false,
        })
        .unwrap_err()
        .to_string();
        assert!(
            apply_refused.contains("Setting up Local HTTPS needs production-write authorization")
                && !apply_refused.contains("PHP"),
            "{apply_refused}"
        );
        save_state(&work, &recorded_for(&root)).unwrap();
        let remove_refused = remove(Some(&root), &work, false).unwrap_err().to_string();
        assert!(
            remove_refused.contains("Removing Local HTTPS needs production-write authorization")
                && !remove_refused.contains("PHP"),
            "{remove_refused}"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
