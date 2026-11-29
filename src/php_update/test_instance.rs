//! Test instances: a copy of an install's `apache` and `php` folders, for
//! trying the PHP switch, rollback and recovery for real without going near
//! the install it came from.
//!
//! Creating one only reads the source. In the copy, every reference to the
//! source folder in Apache's configs and `php.ini` (absolute or
//! drive-relative) points at the copy, Apache listens on
//! `127.0.0.1:<port>` only, and SSL is switched off (no port 443), or with
//! `ssl_port` moved to `127.0.0.1:<ssl_port>` for trying local HTTPS. A
//! copy whose active configuration still has another `Listen`, or includes
//! a file outside the copy, is refused (left without its marker). So is one
//! whose `DocumentRoot`, `Alias`, `ScriptAlias`, logs, `LoadModule`/`LoadFile`,
//! `PHPIniDir` or PHP path settings point outside the copy (or at a path with
//! no drive letter, or pipe a log to a program). The copy's `php.ini` gets the
//! PHP-preparation test settings: logs, sessions and uploads go inside the
//! copy, and `auto_prepend_file` / `auto_append_file` are emptied, so the
//! operator's own bootstrap is not exercised by a test instance. Its
//! Apache runs as a process this app starts and stops, not as a Windows
//! service, with `PATH` naming the copy's `php` folder instead of the
//! source's. The marker file `xampp-toolbox-test-instance.json` is what
//! makes the switch use that process instead of the service.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::prepare::{copy_tree, dir_reference_forms, rewrite_dir_references, test_path_env};
use crate::error::{MigrateError, Result};

pub const MARKER_FILE: &str = "xampp-toolbox-test-instance.json";
const PROCESS_FILE: &str = "xampp-toolbox-test-instance-httpd.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestInstance {
    pub source: PathBuf,
    pub port: u16,
    /// HTTPS kept, on `127.0.0.1:<ssl_port>` (local HTTPS testing).
    #[serde(default)]
    pub ssl_port: Option<u16>,
    pub created_at: DateTime<Utc>,
}

pub fn load(root: &Path) -> Option<TestInstance> {
    serde_json::from_slice(&std::fs::read(root.join(MARKER_FILE)).ok()?).ok()
}

pub fn is_test_instance(root: &Path) -> bool {
    load(root).is_some()
}

/// Before acting on a folder as a test instance, which skips the
/// production-write check and controls a process instead of the services.
/// The marker alone isn't proof: a folder a Windows service runs from is a
/// real install, whatever files are in it.
pub fn require_genuine(root: &Path) -> Result<()> {
    let services = crate::services::services_running_from(root)?;
    if !services.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "{} has a test-instance marker ({MARKER_FILE}), but it has Windows services running from it ({}), \
             so it's a real install. Nothing was changed; delete that marker file if it doesn't belong there",
            root.display(),
            services.join(", ")
        )));
    }
    Ok(())
}

/// Copies `source`'s `apache` and `php` folders (Apache's logs left out) to
/// `dest`, which must not exist yet, plus XAMPP's start page and dashboard,
/// and adjusts the copy as described above. Reads `source` only.
pub fn create(
    source: &Path,
    dest: &Path,
    port: u16,
    ssl_port: Option<u16>,
) -> Result<TestInstance> {
    if !crate::discover::is_probable_xampp(source) {
        return Err(MigrateError::InstallNotFound(source.display().to_string()));
    }
    if dest.exists() {
        return Err(MigrateError::GateBlocked(format!(
            "{} already exists; choose a new folder for the test instance",
            dest.display()
        )));
    }
    crate::safety_io::separate(source, dest)?;
    for p in std::iter::once(port).chain(ssl_port) {
        if p < 1024 || p == 3306 {
            return Err(MigrateError::GateBlocked(format!(
                "choose a port from 1024 up, not {p}"
            )));
        }
    }
    if ssl_port == Some(port) {
        return Err(MigrateError::GateBlocked(
            "the HTTP and HTTPS ports must differ".into(),
        ));
    }

    let apache = dest.join("apache");
    std::fs::create_dir_all(&apache)?;
    for entry in std::fs::read_dir(source.join("apache"))? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().eq_ignore_ascii_case("logs") {
            continue;
        }
        crate::jobs::report_progress(&format!("Copying apache\\{}", name.to_string_lossy()));
        copy_tree(&entry.path(), &apache.join(&name))?;
    }
    std::fs::create_dir_all(apache.join("logs"))?;
    crate::jobs::report_progress("Copying php");
    copy_tree(&source.join("php"), &dest.join("php"))?;
    std::fs::create_dir_all(dest.join("mysql"))?;
    std::fs::create_dir_all(dest.join("tmp"))?;
    let htdocs = dest.join("htdocs");
    std::fs::create_dir_all(&htdocs)?;
    for name in ["index.php", "dashboard"] {
        let from = source.join("htdocs").join(name);
        if from.exists() {
            copy_tree(&from, &htdocs.join(name))?;
        }
    }

    let forms = dir_reference_forms(source);
    let dest_fwd = dest.display().to_string().replace('\\', "/");
    let mut configs: Vec<PathBuf> = walkdir::WalkDir::new(apache.join("conf"))
        .into_iter()
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(std::io::Error::other)?
        .into_iter()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("conf"))
        })
        .collect();
    configs.push(dest.join("php").join("php.ini"));
    for path in &configs {
        let text = std::fs::read_to_string(path)?;
        let rewritten: String = text
            .lines()
            .map(|l| rewrite_dir_references(l, &forms, &dest_fwd) + "\n")
            .collect();
        std::fs::write(path, rewritten)?;
    }
    // The copy's php.ini gets the same test settings as PHP preparation: logs,
    // sessions and uploads go to the copy, and the operator's prepend/append
    // files (often a live site's bootstrap) are not run. Those files are
    // therefore not exercised by testing in this instance.
    std::fs::create_dir_all(dest.join("logs"))?;
    let php_ini = dest.join("php").join("php.ini");
    let ini = std::fs::read_to_string(&php_ini)?;
    let ini = super::prepare::test_ini(&ini, &dest.join("php"), &dest.join("php"), dest);
    std::fs::write(&php_ini, &ini)?;
    let httpd_conf = apache.join("conf").join("httpd.conf");
    let text = std::fs::read_to_string(&httpd_conf)?;
    std::fs::write(
        &httpd_conf,
        isolate_httpd_conf(&text, port, ssl_port.is_some()),
    )?;
    if let Some(ssl_port) = ssl_port {
        for rel in ["extra/httpd-ssl.conf", "extra/httpd-vhosts.conf"] {
            let path = apache.join("conf").join(rel);
            match std::fs::read_to_string(&path) {
                Ok(text) => std::fs::write(&path, isolate_ssl_conf(&text, ssl_port))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    let mut allowed = vec![format!("127.0.0.1:{port}")];
    allowed.extend(ssl_port.map(|p| format!("127.0.0.1:{p}")));
    let mut problems = isolation_problems(&apache, dest, &allowed, &|line: &str| {
        rewrite_dir_references(line, &forms, &dest_fwd)
    })?;
    // Nothing may still run the operator's own bootstrap from php.ini.
    if !super::prepare::auto_include_settings(&ini).is_empty() {
        problems.push("php.ini still sets auto_prepend_file or auto_append_file".into());
    }
    problems.extend(php_ini_problems(&ini, dest));
    if !problems.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "the copy's Apache configuration still reaches outside the test instance: {}. A test instance \
             can't keep these, so it wasn't finished: {} has no test-instance marker and can't be used; \
             delete it. Nothing in {} was changed",
            problems.join("; "),
            dest.display(),
            source.display()
        )));
    }

    let instance = TestInstance {
        source: source.to_path_buf(),
        port,
        ssl_port,
        created_at: Utc::now(),
    };
    crate::safety_io::atomic_write(
        &dest.join(MARKER_FILE),
        &serde_json::to_vec_pretty(&instance)?,
    )?;
    Ok(instance)
}

/// Every active `Listen` becomes `Listen 127.0.0.1:<port>` (once) and the
/// SSL include is commented out (unless `keep_ssl`; see
/// `isolate_ssl_conf`), so the copy can't take 80 or 443.
pub(crate) fn isolate_httpd_conf(text: &str, port: u16, keep_ssl: bool) -> String {
    let mut out = String::new();
    let mut listened = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("listen ") || lower.starts_with("listen\t") {
            if !listened {
                out.push_str(&format!("Listen 127.0.0.1:{port}\n"));
                listened = true;
            }
            out.push_str(&format!("# test instance: {line}\n"));
        } else if !keep_ssl && lower.starts_with("include") && lower.contains("httpd-ssl.conf") {
            out.push_str(&format!("# test instance: {line}\n"));
        } else if lower.starts_with("include") && lower.contains("httpd-ajp.conf") {
            // Stock XAMPP's Tomcat connector (`ProxyPass` to port 8009): the
            // copy must not hand requests to another server.
            out.push_str(&format!("# test instance: {line}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !listened {
        out.push_str(&format!("Listen 127.0.0.1:{port}\n"));
    }
    out
}

/// What in the copy's active Apache configuration would still act outside
/// the copy, following `conf/httpd.conf` through every `Include` /
/// `IncludeOptional` (directories and file-name wildcards included): a
/// `Listen` other than the `allowed` isolated addresses, an include or
/// `ServerRoot` outside `dest` (its listeners, logs and document roots
/// would stay live), or an include that can't be resolved to check.
/// `<IfModule>`/`<IfDefine>` sections count as active, to stay conservative.
/// An included file without the `.conf` extension (not rewritten with the
/// others) first gets the same `rewrite` of source-folder references.
pub(crate) fn isolation_problems(
    apache: &Path,
    dest: &Path,
    allowed: &[String],
    rewrite: &dyn Fn(&str) -> String,
) -> Result<Vec<String>> {
    let inside = |p: &Path| crate::services::path_is_strictly_under_root(p, dest).unwrap_or(false);
    let mut problems = Vec::new();
    let mut defines: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut server_root = apache.to_path_buf();
    let mut queue = vec![apache.join("conf").join("httpd.conf")];
    let mut seen = std::collections::HashSet::new();
    while let Some(file) = queue.pop() {
        if !seen.insert(crate::safety_io::normalized(&file)?) {
            continue;
        }
        // An ANSI (Windows-1252) config is read and written back as such.
        let (mut text, encoding) = crate::error::read_text_file(&file)?;
        if !file
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("conf"))
            && text.lines().any(|l| rewrite(l) != l)
        {
            text = text.lines().map(|l| rewrite(l) + "\n").collect();
            std::fs::write(&file, encoding.encode(&text)?)
                .map_err(|e| MigrateError::io_at(&file, &e))?;
        }
        let name = file
            .strip_prefix(dest)
            .unwrap_or(&file)
            .display()
            .to_string();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (directive, args) = line
                .split_once(char::is_whitespace)
                .map_or((line, ""), |(d, a)| (d, a.trim()));
            let at = format!("{name} line {}", index + 1);
            let Some(args) = expand_defines(args, &defines) else {
                problems.push(format!("{at} uses an undefined variable: {line}"));
                continue;
            };
            let first = unquote(&args);
            match directive.to_ascii_lowercase().as_str() {
                "define" => {
                    let mut parts = args.splitn(2, char::is_whitespace);
                    if let Some(var) = parts.next() {
                        defines.insert(var.to_string(), unquote(parts.next().unwrap_or("").trim()));
                    }
                }
                "serverroot" => {
                    server_root = apache.join(&first);
                    if !inside(&server_root) {
                        problems.push(format!("{at} sets ServerRoot outside the copy ({first})"));
                    }
                }
                // Live data and programs the copy must not reach: where it
                // serves from, writes logs, loads code or its php.ini from.
                // Each must resolve inside the copy (the rewrite already
                // moved every reference to the source folder there).
                "documentroot" | "customlog" | "transferlog" | "scriptlog" | "loadfile"
                | "phpinidir" => {
                    let target = split_args(&args).into_iter().next().unwrap_or_default();
                    if let Some(why) = reaches_outside(&inside, &server_root, &target, false) {
                        problems.push(format!("{at} {directive} {why} ({target})"));
                    }
                }
                "errorlog" => {
                    let target = split_args(&args).into_iter().next().unwrap_or_default();
                    if let Some(why) = reaches_outside(&inside, &server_root, &target, true) {
                        problems.push(format!("{at} {directive} {why} ({target})"));
                    }
                }
                "alias" | "scriptalias" | "aliasmatch" | "scriptaliasmatch" => {
                    let target = split_args(&args).into_iter().nth(1).unwrap_or_default();
                    // A regex target's `$1` stands for part of the URL.
                    let literal = target.replace("$1", "x");
                    if let Some(why) = reaches_outside(&inside, &server_root, &literal, false) {
                        problems.push(format!("{at} {directive} {why} ({target})"));
                    }
                }
                "loadmodule" => {
                    let target = split_args(&args).into_iter().nth(1).unwrap_or_default();
                    if let Some(why) = reaches_outside(&inside, &server_root, &target, false) {
                        problems.push(format!("{at} {directive} {why} ({target})"));
                    }
                }
                "php_value" | "php_admin_value" => {
                    let parts = split_args(&args);
                    let name = parts.first().map(|n| n.to_ascii_lowercase()).unwrap_or_default();
                    if PHP_PATH_SETTINGS.contains(&name.as_str()) {
                        let value = parts.get(1).cloned().unwrap_or_default();
                        if let Some(why) =
                            setting_reaches_outside(&inside, &server_root, &name, &value)
                        {
                            problems.push(format!("{at} {directive} {name} {why} ({value})"));
                        }
                    }
                }
                // A rewrite map can run a program, read a file or query a
                // database that the copy doesn't own.
                "rewritemap" => {
                    let source = split_args(&args).into_iter().nth(1).unwrap_or_default();
                    let lower = source.to_ascii_lowercase();
                    let kind = lower.split(':').next().unwrap_or_default();
                    match kind {
                        "prg" | "txt" | "rnd" | "dbm" => {
                            let rest = source.split_once(':').map_or("", |(_, r)| r);
                            let target = split_args(rest).into_iter().next().unwrap_or_default();
                            if let Some(why) =
                                reaches_outside(&inside, &server_root, &target, false)
                            {
                                problems.push(format!("{at} {directive} {kind} {why} ({target})"));
                            }
                        }
                        "dbd" | "fastdbd" => problems.push(format!(
                            "{at} {directive} queries a database the copy doesn't own ({source})"
                        )),
                        _ => {}
                    }
                }
                // Requests handed to another server (a live PHP-FPM or an
                // application on another port); `ProxyPass /x !` only
                // excludes a path.
                "proxypass" | "proxypassmatch" => {
                    if split_args(&args).last().map(String::as_str) != Some("!") {
                        problems.push(format!(
                            "{at} {directive} hands requests to another server ({args})"
                        ));
                    }
                }
                // The handler is a URL path that Apache resolves through
                // aliases, so it can't be confirmed to stay inside the copy.
                "action" => problems.push(format!(
                    "{at} {directive} runs a handler that can't be confirmed to stay inside the copy ({args})"
                )),
                "scriptinterpretersource" => {
                    if first.to_ascii_lowercase().starts_with("registry") {
                        problems.push(format!(
                            "{at} {directive} runs the program Windows registers for the file type ({first})"
                        ));
                    }
                }
                "fcgidwrapper" => {
                    let target = split_args(&args).into_iter().next().unwrap_or_default();
                    if let Some(why) = reaches_outside(&inside, &server_root, &target, false) {
                        problems.push(format!("{at} {directive} {why} ({target})"));
                    }
                }
                "listen" => {
                    let address = args.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !allowed.iter().any(|a| a.eq_ignore_ascii_case(&address)) {
                        problems.push(format!("{at} listens on {address}"));
                    }
                }
                "include" | "includeoptional" => {
                    if first.is_empty() {
                        problems.push(format!("{at} has an include without a path"));
                        continue;
                    }
                    let target = server_root.join(&first);
                    let (parent, pattern) = match (target.parent(), target.file_name()) {
                        (Some(parent), Some(pattern)) => (parent, pattern.to_string_lossy()),
                        _ => {
                            problems.push(format!("{at} includes {first}, which can't be checked"));
                            continue;
                        }
                    };
                    if parent.to_string_lossy().contains(['*', '?']) {
                        problems.push(format!(
                            "{at} includes {first}; a wildcard folder can't be checked"
                        ));
                        continue;
                    }
                    let wildcard = pattern.contains(['*', '?']);
                    if !inside(if wildcard { parent } else { &target }) {
                        problems.push(format!("{at} includes {first}, outside the copy"));
                        continue;
                    }
                    let matches: Vec<PathBuf> = if wildcard {
                        match std::fs::read_dir(parent) {
                            Ok(entries) => entries
                                .map(|e| e.map(|e| e.path()))
                                .collect::<std::io::Result<Vec<_>>>()?
                                .into_iter()
                                .filter(|p| {
                                    p.file_name().is_some_and(|n| {
                                        wildcard_match(&pattern, &n.to_string_lossy())
                                    })
                                })
                                .collect(),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
                            Err(e) => return Err(e.into()),
                        }
                    } else {
                        vec![target]
                    };
                    for path in matches {
                        if path.is_dir() {
                            for entry in walkdir::WalkDir::new(&path) {
                                let entry = entry.map_err(std::io::Error::other)?;
                                if entry.file_type().is_file() {
                                    queue.push(entry.into_path());
                                }
                            }
                        } else if path.is_file() {
                            queue.push(path);
                        }
                        // Missing: Apache itself refuses a missing Include;
                        // IncludeOptional skips it.
                    }
                }
                _ => {}
            }
        }
    }
    Ok(problems)
}

/// PHP settings that name a file or folder the copy would read, run or write.
pub(crate) const PHP_PATH_SETTINGS: &[&str] = &[
    "auto_prepend_file",
    "auto_append_file",
    "session.save_path",
    "error_log",
    "upload_tmp_dir",
    "sys_temp_dir",
    "extension_dir",
    // Code the copy would execute from, mail it would send, and files it
    // would write that a live site may share.
    "include_path",
    "sendmail_path",
    "opcache.file_cache",
    "opcache.error_log",
    "xdebug.log",
    "xdebug.output_dir",
    "mail.log",
    "soap.wsdl_cache_dir",
];

/// [`reaches_outside`] for a PHP setting's value: `include_path` is a
/// `;`-separated list, `sendmail_path` a command whose program is its first
/// word; `error_log` may be `syslog`. `session.save_path` may be `N;path` or
/// `N;MODE;path`, where PHP writes to the part after the last `;`.
/// `auto_prepend_file` / `auto_append_file` set to `none` name no file.
fn setting_reaches_outside(
    inside: &dyn Fn(&Path) -> bool,
    relative_to: &Path,
    name: &str,
    value: &str,
) -> Option<&'static str> {
    let items: Vec<String> = match name {
        "include_path" => value.split(';').map(|i| i.trim().to_string()).collect(),
        "sendmail_path" => split_args(value).into_iter().take(1).collect(),
        "session.save_path" => vec![value
            .rsplit(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_string()],
        "auto_prepend_file" | "auto_append_file" if value.trim().eq_ignore_ascii_case("none") => {
            return None
        }
        _ => vec![value.trim().to_string()],
    };
    items
        .iter()
        .find_map(|item| reaches_outside(inside, relative_to, item, name == "error_log"))
}

/// What in `ini` (a copy's or a test stack's `php.ini`) would still read,
/// run or write outside `dest`: every active setting in
/// [`PHP_PATH_SETTINGS`] must resolve inside it (the last one wins, as in
/// PHP). Relative values are taken from `dest\php`.
pub(crate) fn php_ini_problems(ini: &str, dest: &Path) -> Vec<String> {
    let inside = |p: &Path| crate::services::path_is_strictly_under_root(p, dest).unwrap_or(false);
    let relative_to = dest.join("php");
    let mut values: std::collections::BTreeMap<String, String> = Default::default();
    for line in ini.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('[') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if !PHP_PATH_SETTINGS.contains(&key.as_str()) {
            continue;
        }
        let value = value.trim();
        let value = match value.strip_prefix('"') {
            Some(rest) => rest.split('"').next().unwrap_or_default().to_string(),
            None => value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_string(),
        };
        values.insert(key, value);
    }
    values
        .iter()
        // PHP's own built-in default: the line changes nothing (PHP uses the
        // same value without it) and every stock php.ini carries it.
        .filter(|(key, value)| !(key.as_str() == "soap.wsdl_cache_dir" && value.as_str() == "/tmp"))
        .filter_map(|(key, value)| {
            setting_reaches_outside(&inside, &relative_to, key, value)
                .map(|why| format!("php.ini {key} {why} ({value})"))
        })
        .collect()
}

/// What the `.htaccess` files under `root` would make a test copy at `dest`
/// read, run or write outside itself. With `AllowOverride All`, a site's
/// `php_value` / `php_admin_value` / `php_flag` lines apply under mod_php
/// (Wordfence's "Extended Protection" adds `php_value auto_prepend_file`
/// naming production's site), and a `ProxyPass` hands requests to another
/// server. The same rules as the copy's Apache configuration
/// ([`isolation_problems`]) apply. Each problem names the file and line.
///
/// `published_at` is where `root` is (or will be) served from: relative
/// values resolve against the matching folder there. The walk never follows
/// links or junctions and stops at the htdocs depth and file-count limits
/// ([`crate::file_inventory::htdocs_reconcile_limits`]); a folder that
/// can't be listed, or limits that stop the walk, are problems too, so an
/// unchecked `.htaccess` never passes.
pub(crate) fn htaccess_problems(root: &Path, published_at: &Path, dest: &Path) -> Vec<String> {
    let (max_depth, max_files) = crate::file_inventory::htdocs_reconcile_limits();
    htaccess_problems_within(root, published_at, dest, max_depth, max_files)
}

fn htaccess_problems_within(
    root: &Path,
    published_at: &Path,
    dest: &Path,
    max_depth: usize,
    max_files: usize,
) -> Vec<String> {
    let inside = |p: &Path| crate::services::path_is_strictly_under_root(p, dest).unwrap_or(false);
    let mut problems = Vec::new();
    if !root.is_dir() {
        return problems;
    }
    let mut seen = 0usize;
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                let at = e
                    .path()
                    .map_or_else(|| root.display().to_string(), |p| p.display().to_string());
                problems.push(format!(
                    "{at} can't be listed to check its .htaccess files ({e})"
                ));
                continue;
            }
        };
        seen += 1;
        if seen > max_files || entry.depth() > max_depth {
            problems.push(format!(
                "{} holds more than the htdocs limits (depth {max_depth}, {max_files} files), so not \
                 every .htaccess in it could be checked; raise the limits in Settings, or move \
                 folders out of the test copy's htdocs",
                root.display()
            ));
            break;
        }
        if !entry.file_type().is_file()
            || !entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(".htaccess")
        {
            continue;
        }
        let file = entry.path();
        let served_dir = file
            .parent()
            .and_then(|d| d.strip_prefix(root).ok())
            .map_or_else(|| published_at.to_path_buf(), |rel| published_at.join(rel));
        let text = match crate::error::read_text_file(file) {
            Ok((text, _)) => text,
            Err(e) => {
                problems.push(format!(
                    "{} can't be read to check it ({e})",
                    file.display()
                ));
                continue;
            }
        };
        problems.extend(htaccess_text_problems(
            &text,
            &file.display().to_string(),
            &served_dir,
            &inside,
        ));
    }
    problems
}

/// [`htaccess_problems`] for one file's text; `name` labels the file.
fn htaccess_text_problems(
    text: &str,
    name: &str,
    served_dir: &Path,
    inside: &dyn Fn(&Path) -> bool,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (directive, args) = line
            .split_once(char::is_whitespace)
            .map_or((line, ""), |(d, a)| (d, a.trim()));
        let at = format!("{name} line {}", index + 1);
        match directive.to_ascii_lowercase().as_str() {
            "php_value" | "php_admin_value" | "php_flag" | "php_admin_flag" => {
                let parts = split_args(args);
                let setting = parts
                    .first()
                    .map(|n| n.to_ascii_lowercase())
                    .unwrap_or_default();
                if PHP_PATH_SETTINGS.contains(&setting.as_str()) {
                    let value = parts.get(1).cloned().unwrap_or_default();
                    if let Some(why) = setting_reaches_outside(inside, served_dir, &setting, &value)
                    {
                        problems.push(format!("{at}: {directive} {setting} {why} ({value})"));
                    }
                }
            }
            "proxypass" | "proxypassmatch"
                if split_args(args).last().map(String::as_str) != Some("!") =>
            {
                problems.push(format!(
                    "{at}: {directive} hands requests to another server ({args})"
                ));
            }
            _ => {}
        }
    }
    problems
}

/// Whitespace-separated arguments, a double-quoted one kept whole.
fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = s.trim().chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' || c == '\'' {
            chars.next();
            let mut arg = String::new();
            for ch in chars.by_ref() {
                if ch == c {
                    break;
                }
                arg.push(ch);
            }
            out.push(arg);
        } else {
            let mut arg = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                arg.push(ch);
                chars.next();
            }
            out.push(arg);
        }
    }
    out
}

/// Why `raw` (a path as an Apache or PHP setting writes it) can't be
/// confirmed to stay inside the copy; `None` when it does. Relative paths are
/// taken from `server_root`, as Apache does. A path with no drive letter
/// resolves on whatever drive is current, and a piped log runs a program, so
/// neither can be confirmed. `errorlog` may also be `syslog`.
fn reaches_outside(
    inside: &dyn Fn(&Path) -> bool,
    server_root: &Path,
    raw: &str,
    is_error_log: bool,
) -> Option<&'static str> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with('|') {
        return Some("pipes to a program");
    }
    if is_error_log && raw.to_ascii_lowercase().starts_with("syslog") {
        return None;
    }
    let back = raw.replace('/', "\\");
    let drive_qualified = back.as_bytes().get(1) == Some(&b':');
    if !drive_qualified && back.starts_with('\\') {
        return Some("has no drive letter, so it resolves on whatever drive is current");
    }
    let path = if drive_qualified {
        PathBuf::from(raw)
    } else {
        server_root.join(raw)
    };
    if inside(&path) {
        None
    } else {
        Some("reaches outside the copy")
    }
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    match s.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or_default().to_string(),
        None => s.split_whitespace().next().unwrap_or_default().to_string(),
    }
}

/// `${NAME}` replaced from `Define`s; `None` when one isn't defined.
fn expand_defines(s: &str, defines: &std::collections::HashMap<String, String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let end = rest[start..].find('}')? + start;
        out.push_str(defines.get(&rest[start + 2..end])?);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// Case-insensitive `*` / `?` match of a whole file name.
pub(crate) fn wildcard_match(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some(('*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some(('?', rest)) => !n.is_empty() && go(rest, &n[1..]),
            Some((c, rest)) => {
                n.first().is_some_and(|f| f.eq_ignore_ascii_case(c)) && go(rest, &n[1..])
            }
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    go(&p, &n)
}

/// For an instance that keeps HTTPS: the first active `Listen` becomes
/// `Listen 127.0.0.1:<ssl_port>` (others are commented out), and `:443` in
/// `<VirtualHost ...>` lines becomes `:<ssl_port>`.
pub(crate) fn isolate_ssl_conf(text: &str, ssl_port: u16) -> String {
    let mut out = String::new();
    let mut listened = false;
    for line in text.lines() {
        let lower = line.trim_start().to_ascii_lowercase();
        if lower.starts_with("listen ") || lower.starts_with("listen\t") {
            if !listened {
                out.push_str(&format!("Listen 127.0.0.1:{ssl_port}\n"));
                listened = true;
            }
            out.push_str(&format!("# test instance: {line}\n"));
        } else if lower.starts_with("<virtualhost") {
            out.push_str(&line.replace(":443", &format!(":{ssl_port}")));
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Starting and stopping an install's Apache: the Windows service for a
/// real install, a process for a test instance.
pub trait ApacheControl {
    fn stop(&self) -> Result<()>;
    fn start(&self) -> Result<()>;
    /// Whether it is running now. A state that can't be read, or is on its
    /// way somewhere (pending), is an error rather than a guess.
    fn running(&self) -> Result<bool>;
    /// `httpd -t` on the install's own config, as Apache will run it.
    fn config_test(&self) -> Result<()>;
    fn describe(&self) -> String;
}

/// The test instance's Apache, run as `httpd.exe -X` (one process) and
/// tracked by PID and creation time so a reused PID is never stopped.
pub struct InstanceApache {
    pub root: PathBuf,
    pub instance: TestInstance,
}

impl InstanceApache {
    pub fn for_root(root: &Path) -> Option<Self> {
        Some(Self {
            root: root.to_path_buf(),
            instance: load(root)?,
        })
    }

    fn httpd(&self) -> PathBuf {
        self.root.join("apache").join("bin").join("httpd.exe")
    }

    fn conf(&self) -> PathBuf {
        self.root.join("apache").join("conf").join("httpd.conf")
    }

    fn process_file(&self) -> PathBuf {
        self.root.join(PROCESS_FILE)
    }

    pub fn is_running(&self) -> bool {
        crate::owned_process::OwnedProcess::load(&self.process_file()).is_some_and(|p| p.matches())
    }

    /// `PATH` with the source install's `php` folder swapped for this
    /// instance's, as the switch will look on a real install.
    pub fn path_env(&self) -> std::ffi::OsString {
        test_path_env(
            &std::env::var_os("PATH").unwrap_or_default(),
            &self.instance.source.join("php"),
            &self.root.join("php"),
        )
        .0
    }
}

/// `httpd -t` for an install's own config. `path` overrides `PATH` (test
/// instances).
/// Runs `httpd <flag>` on the install's own config; success and the output.
fn run_httpd(
    httpd: &Path,
    root: &Path,
    path: Option<std::ffi::OsString>,
    flag: &str,
) -> Result<(bool, String)> {
    run_httpd_with_timeout(httpd, root, path, flag, crate::platform::PROBE_TIMEOUT)
}

fn run_httpd_with_timeout(
    httpd: &Path,
    root: &Path,
    path: Option<std::ffi::OsString>,
    flag: &str,
    timeout: std::time::Duration,
) -> Result<(bool, String)> {
    let apache = root.join("apache");
    let mut cmd = crate::platform::command(httpd);
    cmd.args([
        flag,
        "-d",
        &apache.to_string_lossy(),
        "-f",
        &apache.join("conf").join("httpd.conf").to_string_lossy(),
    ])
    .current_dir(apache.join("bin"));
    if let Some(path) = path {
        cmd.env("PATH", path);
    }
    let out = crate::platform::output_with_timeout(&mut cmd, timeout).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            MigrateError::ToolMissing(format!("{}: {e}", httpd.display()))
        } else {
            MigrateError::GateBlocked(format!(
                "Apache's configuration check (httpd {flag}) didn't finish: {e}"
            ))
        }
    })?;
    Ok((
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    ))
}

/// `httpd -S`: how Apache maps ports and names to virtual hosts (with the
/// file and line of each). Reads only.
pub fn vhost_map(httpd: &Path, root: &Path, path: Option<std::ffi::OsString>) -> Result<String> {
    let (ok, text) = run_httpd(httpd, root, path, "-S")?;
    if ok {
        Ok(text)
    } else {
        Err(MigrateError::GateBlocked(format!(
            "httpd -S failed: {}",
            text.trim()
        )))
    }
}

pub fn config_test(httpd: &Path, root: &Path, path: Option<std::ffi::OsString>) -> Result<()> {
    let (ok, text) = run_httpd(httpd, root, path, "-t")?;
    if ok && text.contains("Syntax OK") {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(format!(
            "Apache's configuration check failed: {}",
            text.trim()
        )))
    }
}

impl ApacheControl for InstanceApache {
    fn stop(&self) -> Result<()> {
        if let Some(process) = crate::owned_process::OwnedProcess::load(&self.process_file()) {
            process.stop()?;
        }
        let _ = std::fs::remove_file(self.process_file());
        wait_for_port(self.instance.port, true, Duration::from_secs(15))
    }

    fn start(&self) -> Result<()> {
        if self.is_running() {
            return Ok(());
        }
        let port = self.instance.port;
        if let Some(holder) = crate::ports::port_holder(port) {
            return Err(MigrateError::GateBlocked(
                crate::ports::port_in_use_message(port, &holder),
            ));
        }
        let apache = self.root.join("apache");
        // Apache outlives this process. Had it inherited our stdout/stderr,
        // whatever reads our output (a script, a pipe) would wait for it to
        // exit, i.e. forever.
        stop_std_handles_being_inherited();
        let child = crate::platform::command(self.httpd())
            .args([
                "-X",
                "-d",
                &apache.to_string_lossy(),
                "-f",
                &self.conf().to_string_lossy(),
            ])
            .current_dir(apache.join("bin"))
            .env("PATH", self.path_env())
            .env("PHPRC", self.root.join("php"))
            .env("PHP_INI_SCAN_DIR", "")
            .env_remove("MYSQL_PWD")
            .env_remove("XAMPP_TOOLBOX_DB_PASSWORD")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| MigrateError::ToolMissing(format!("{}: {e}", self.httpd().display())))?;
        let startup = crate::owned_process::StartupChild::new(child, self.process_file());
        let process = crate::owned_process::OwnedProcess::capture(
            startup.child.id(),
            &self.httpd(),
            &self.conf(),
        )?;
        process.save(&self.process_file())?;
        wait_for_port(port, false, Duration::from_secs(30)).map_err(|_| {
            MigrateError::GateBlocked(crate::failure_logs::append(
                &format!(
                    "the test instance's Apache didn't start; see {}",
                    apache.join("logs/error.log").display()
                ),
                &self.root,
                &[
                    crate::failure_logs::Server::Apache,
                    crate::failure_logs::Server::Php,
                ],
            ))
        })?;
        if !process.owns_port(port) {
            let _ = process.stop();
            return Err(MigrateError::GateBlocked(format!(
                "something else answered on port {port}, not the test instance's Apache"
            )));
        }
        startup.commit();
        Ok(())
    }

    fn config_test(&self) -> Result<()> {
        config_test(&self.httpd(), &self.root, Some(self.path_env()))
    }

    fn running(&self) -> Result<bool> {
        Ok(self.is_running())
    }

    fn describe(&self) -> String {
        format!(
            "test instance Apache on 127.0.0.1:{} ({})",
            self.instance.port,
            self.root.display()
        )
    }
}

/// Clears the inherit flag on this process's stdin, stdout and stderr.
/// Children that should share them still get them: `Stdio::inherit`
/// duplicates the handle as inheritable for that child only.
#[cfg(windows)]
fn stop_std_handles_being_inherited() {
    use windows_sys::Win32::Foundation::{
        SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle returns a handle owned by this process (or
        // null/invalid, skipped); SetHandleInformation only changes a flag.
        unsafe {
            let handle = GetStdHandle(id);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

#[cfg(not(windows))]
fn stop_std_handles_being_inherited() {}

/// Waits until `port` is free (`want_free`) or taken.
fn wait_for_port(port: u16, want_free: bool, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if crate::ports::is_port_free(port) == want_free {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(MigrateError::Other(format!(
        "port {port} didn't become {} in time",
        if want_free { "free" } else { "taken" }
    )))
}

/// A real install's Apache Windows service.
pub struct ServiceApache {
    pub root: PathBuf,
    pub name: String,
}

const SERVICE_TIMEOUT: Duration = Duration::from_secs(60);

impl ApacheControl for ServiceApache {
    fn stop(&self) -> Result<()> {
        crate::elevation::require_elevated("Stopping Apache")?;
        crate::services::request_service_state(&self.name, false)?;
        crate::services::wait_for_service_state(&self.name, false, SERVICE_TIMEOUT)
    }

    fn start(&self) -> Result<()> {
        crate::elevation::require_elevated("Starting Apache")?;
        crate::services::request_service_state(&self.name, true)?;
        crate::services::wait_for_service_state(&self.name, true, SERVICE_TIMEOUT)
    }

    fn config_test(&self) -> Result<()> {
        config_test(
            &self.root.join("apache").join("bin").join("httpd.exe"),
            &self.root,
            None,
        )
    }

    fn running(&self) -> Result<bool> {
        crate::services::service_running(&self.name)
    }

    fn describe(&self) -> String {
        format!("Windows service {}", self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Qualification against a real install, which fixtures can't stand in
    /// for: a test instance made from the install named by
    /// `XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT` (read only; its `apache` and
    /// `php` folders are copied to a temporary folder, nothing is started)
    /// must pass its own isolation check. A stock install must never be
    /// refused a test instance.
    #[test]
    #[ignore = "needs XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT (a real install, read only); copies apache and php"]
    fn a_test_instance_can_be_made_from_a_real_install() {
        let real = PathBuf::from(
            std::env::var_os("XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT")
                .expect("set XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT to a real XAMPP folder"),
        );
        let base = std::env::temp_dir().join(format!(
            "xampp-instance-real-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let outcome = create(&real, &base.join("instance"), 8091, Some(8491));
        let _ = std::fs::remove_dir_all(&base);
        if let Err(e) = outcome {
            panic!("{e}");
        }
    }

    /// What every stock XAMPP carries must not refuse a test stack: the
    /// Tomcat connector include is switched off in the copy, and
    /// `soap.wsdl_cache_dir="/tmp"` is PHP's own built-in default.
    #[test]
    fn stock_xampp_settings_never_refuse_a_test_stack() {
        let stock = "Listen 80\n<IfModule mod_proxy_ajp.c>\nInclude \"conf/extra/httpd-ajp.conf\"\n</IfModule>\n";
        let isolated = isolate_httpd_conf(stock, 8081, false);
        assert!(
            isolated.contains("# test instance: Include \"conf/extra/httpd-ajp.conf\""),
            "{isolated}"
        );
        assert!(
            !isolated.lines().any(|l| l.starts_with("Include")),
            "{isolated}"
        );

        let dest = Path::new(r"C:\work\instance");
        assert!(php_ini_problems("[soap]\nsoap.wsdl_cache_dir=\"/tmp\"\n", dest).is_empty());
        // Only the built-in default is let through; a chosen folder elsewhere isn't.
        let elsewhere =
            php_ini_problems("[soap]\nsoap.wsdl_cache_dir=\"D:/live/cache\"\n", dest).join("\n");
        assert!(
            elsewhere.contains("soap.wsdl_cache_dir reaches outside"),
            "{elsewhere}"
        );
        let no_drive =
            php_ini_problems("[soap]\nsoap.wsdl_cache_dir=\"/var/cache\"\n", dest).join("\n");
        assert!(no_drive.contains("no drive letter"), "{no_drive}");
    }

    #[test]
    fn an_undecodable_config_cannot_produce_a_usable_test_instance() {
        let base = std::env::temp_dir().join(format!(
            "xampp-instance-encoding-{:016x}",
            rand::random::<u64>()
        ));
        let source = base.join("source");
        for dir in ["apache/conf", "mysql", "php", "htdocs"] {
            std::fs::create_dir_all(source.join(dir)).unwrap();
        }
        std::fs::write(source.join("apache/conf/httpd.conf"), b"Listen 80\n#\xff\n").unwrap();
        std::fs::write(source.join("php/php.ini"), b"extension_dir=ext\n").unwrap();
        let before = crate::file_inventory::FileInventory::capture(&source).unwrap();
        let dest = base.join("instance");
        assert!(create(&source, &dest, 8181, None).is_err());
        assert!(!dest.join(MARKER_FILE).exists());
        before.verify(&source).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    /// A source install whose httpd.conf is `main` plus the given files
    /// under `apache/conf`; `{SRC}` in any text is the source folder.
    fn isolation_fixture(main: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "xampp-instance-isolation-{:016x}",
            rand::random::<u64>()
        ));
        let source = base.join("source");
        for dir in [
            "apache/conf/extra",
            "apache/conf/original",
            "mysql",
            "php",
            "htdocs",
        ] {
            std::fs::create_dir_all(source.join(dir)).unwrap();
        }
        let src = source.display().to_string().replace('\\', "/");
        std::fs::write(
            source.join("apache/conf/httpd.conf"),
            main.replace("{SRC}", &src),
        )
        .unwrap();
        for (rel, text) in files {
            std::fs::write(
                source.join("apache/conf").join(rel),
                text.replace("{SRC}", &src),
            )
            .unwrap();
        }
        std::fs::write(source.join("php/php.ini"), "extension_dir=ext\n").unwrap();
        (base, source)
    }

    const MAIN: &str = "Define SRVROOT \"{SRC}/apache\"\nServerRoot \"${SRVROOT}\"\nListen 80\n\
                        Include conf/extra/httpd-xampp.conf\nInclude \"conf/extra/httpd-ssl.conf\"\n\
                        IncludeOptional conf/extra/site-*.conf\n";

    #[test]
    fn a_standard_layout_gets_a_usable_instance_with_or_without_ssl() {
        let (base, source) = isolation_fixture(
            MAIN,
            &[
                ("extra/httpd-xampp.conf", "Alias /x \"{SRC}/htdocs/x\"\n"),
                (
                    "extra/httpd-ssl.conf",
                    "Listen 443\n<VirtualHost _default_:443>\n</VirtualHost>\n",
                ),
                ("extra/site-a.conf", "ErrorLog \"${SRVROOT}/logs/a.log\"\n"),
                ("extra/site-a.vhosts", "Listen 0.0.0.0:9099\n"),
                // Not included: Apache never reads it.
                (
                    "original/httpd.conf",
                    "Listen 80\nInclude D:/elsewhere/live.conf\n",
                ),
            ],
        );
        let before = crate::file_inventory::FileInventory::capture(&source).unwrap();
        for (name, ssl) in [("plain", None), ("ssl", Some(8443))] {
            let dest = base.join(name);
            create(&source, &dest, 8181, ssl).unwrap();
            assert!(dest.join(MARKER_FILE).exists());
        }
        before.verify(&source).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn an_extra_listener_or_outside_include_refuses_the_instance() {
        let outside = std::env::temp_dir().join(format!(
            "xampp-instance-live-vhosts-{:016x}.conf",
            rand::random::<u64>()
        ));
        std::fs::write(&outside, "ErrorLog D:/live/error.log\n").unwrap();
        let outside_fwd = outside.display().to_string().replace('\\', "/");
        /// httpd.conf, extra files under conf, and the expected refusal.
        type Case<'a> = (String, Vec<(&'a str, String)>, &'a str);
        let cases: Vec<Case> = vec![
            (
                format!("{MAIN}Include conf/extra/custom.conf\n"),
                vec![("extra/custom.conf", "Listen 0.0.0.0:9099\n".into())],
                "listens on 0.0.0.0:9099",
            ),
            (
                MAIN.to_string(),
                vec![(
                    "extra/site-b.conf",
                    "<IfModule x>\nListen 8443 https\n</IfModule>\n".into(),
                )],
                "listens on 8443 https",
            ),
            (
                format!("{MAIN}Include \"{outside_fwd}\"\n"),
                vec![],
                "outside the copy",
            ),
            (
                format!("{MAIN}Include conf/extra/custom.inc\n"),
                vec![("extra/custom.inc", format!("Include {outside_fwd}\n"))],
                "outside the copy",
            ),
            (
                format!("{MAIN}Include ${{UNSET}}/x.conf\n"),
                vec![],
                "undefined variable",
            ),
        ];
        for (main, files, expected) in cases {
            let files: Vec<(&str, &str)> = files.iter().map(|(r, t)| (*r, t.as_str())).collect();
            let (base, source) = isolation_fixture(&main, &files);
            let before = crate::file_inventory::FileInventory::capture(&source).unwrap();
            let dest = base.join("instance");
            let error = create(&source, &dest, 8181, None).unwrap_err().to_string();
            assert!(error.contains(expected), "{expected}: {error}");
            assert!(!dest.join(MARKER_FILE).exists());
            before.verify(&source).unwrap();
            std::fs::remove_dir_all(base).unwrap();
        }
        std::fs::remove_file(outside).unwrap();
    }

    /// A sibling live application the source's configs reach (directly and
    /// through an include): no usable test instance may keep any of it, and
    /// nothing in the live folder is touched.
    #[test]
    fn external_aliases_roots_logs_and_modules_refuse_the_instance() {
        let live = std::env::temp_dir().join(format!(
            "xampp-instance-live-app-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(live.join("shared")).unwrap();
        std::fs::write(
            live.join("shared/bootstrap.php"),
            "<?php // live bootstrap\n",
        )
        .unwrap();
        std::fs::write(live.join("sentinel.txt"), "live data").unwrap();
        let live_fwd = live.display().to_string().replace('\\', "/");
        let cases: Vec<(String, &str)> = vec![
            (format!("Alias /live \"{live_fwd}/shared\"\n"), "alias reaches outside the copy"),
            (format!("ScriptAlias /cgi \"{live_fwd}/shared\"\n"), "scriptalias reaches outside"),
            (format!("AliasMatch ^/l/(.*) \"{live_fwd}/shared/$1\"\n"), "aliasmatch reaches outside"),
            (format!("DocumentRoot \"{live_fwd}/shared\"\n"), "documentroot reaches outside"),
            (format!("CustomLog \"{live_fwd}/access.log\" combined\n"), "customlog reaches outside"),
            (format!("ErrorLog \"{live_fwd}/error.log\"\n"), "errorlog reaches outside"),
            ("CustomLog \"|bin/rotatelogs.exe x\" combined\n".into(), "pipes to a program"),
            ("DocumentRoot \"/live/site\"\n".into(), "no drive letter"),
            (format!("LoadModule x_module \"{live_fwd}/x.so\"\n"), "loadmodule reaches outside"),
            (format!("PHPIniDir \"{live_fwd}\"\n"), "phpinidir reaches outside"),
            (
                format!("php_admin_value auto_prepend_file \"{live_fwd}/shared/bootstrap.php\"\n"),
                "auto_prepend_file reaches outside",
            ),
            (
                format!("<VirtualHost *:80>\nphp_value session.save_path \"{live_fwd}/sessions\"\n</VirtualHost>\n"),
                "session.save_path reaches outside",
            ),
            (
                format!("php_value include_path \".;{live_fwd}/shared\"\n"),
                "include_path reaches outside",
            ),
            (
                format!("php_admin_value sendmail_path \"{live_fwd}/mail.exe -t\"\n"),
                "sendmail_path reaches outside",
            ),
            (
                format!("RewriteMap live prg:{live_fwd}/map.exe\n"),
                "rewritemap prg reaches outside",
            ),
            (
                format!("RewriteMap live txt:{live_fwd}/map.txt\n"),
                "rewritemap txt reaches outside",
            ),
            ("RewriteMap live dbd:SELECT\n".into(), "queries a database"),
            (
                "ProxyPass /app fcgi://127.0.0.1:9000/x\n".into(),
                "hands requests to another server",
            ),
            (
                "ProxyPassMatch ^/(.*\\.php)$ fcgi://127.0.0.1:9000/x/$1\n".into(),
                "hands requests to another server",
            ),
            (
                "Action application/x-httpd-php /live-php/php-cgi.exe\n".into(),
                "can't be confirmed to stay inside the copy",
            ),
            (
                "ScriptInterpreterSource registry\n".into(),
                "runs the program windows registers",
            ),
            (
                format!("FcgidWrapper \"{live_fwd}/php-cgi.exe\" .php\n"),
                "fcgidwrapper reaches outside",
            ),
        ];
        for (extra, expected) in cases {
            // Directly in httpd.conf, and in an included file.
            for in_include in [false, true] {
                let (main, files) = if in_include {
                    (
                        format!("{MAIN}Include conf/extra/live.conf\n"),
                        vec![("extra/live.conf", extra.clone())],
                    )
                } else {
                    (format!("{MAIN}{extra}"), vec![])
                };
                let files: Vec<(&str, &str)> =
                    files.iter().map(|(r, t)| (*r, t.as_str())).collect();
                let (base, source) = isolation_fixture(&main, &files);
                let dest = base.join("instance");
                let error = create(&source, &dest, 8181, None).unwrap_err().to_string();
                assert!(
                    error.to_ascii_lowercase().contains(expected),
                    "{expected}: {error}"
                );
                assert!(!dest.join(MARKER_FILE).exists(), "{expected}");
                std::fs::remove_dir_all(base).unwrap();
            }
        }
        assert_eq!(
            std::fs::read_to_string(live.join("sentinel.txt")).unwrap(),
            "live data"
        );
        std::fs::remove_dir_all(live).unwrap();
    }

    #[test]
    fn the_copys_php_ini_runs_no_bootstrap_and_writes_only_inside_the_copy() {
        let (base, source) = isolation_fixture(MAIN, &[]);
        let shared = base.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let shared_fwd = shared.display().to_string().replace('\\', "/");
        std::fs::write(
            source.join("php/php.ini"),
            format!(
                "[PHP]\nextension_dir=ext\nauto_prepend_file = \"{shared_fwd}/boot.php\"\n\
                 auto_append_file = {shared_fwd}/end.php\nsession.save_path = \"{shared_fwd}/sess\"\n\
                 error_log = \"{shared_fwd}/php.log\"\nupload_tmp_dir = {shared_fwd}/up\n\
                 sendmail_path = \"{shared_fwd}/mail.exe -t\"\nopcache.file_cache = \"{shared_fwd}/opc\"\n\
                 xdebug.log = \"{shared_fwd}/xdebug.log\"\nxdebug.output_dir = \"{shared_fwd}/xd\"\n\
                 mail.log = \"{shared_fwd}/mail.log\"\nsoap.wsdl_cache_dir = \"{shared_fwd}/wsdl\"\n"
            ),
        )
        .unwrap();
        let dest = base.join("instance");
        create(&source, &dest, 8181, None).unwrap();
        let ini = std::fs::read_to_string(dest.join("php/php.ini")).unwrap();
        assert!(
            super::super::prepare::auto_include_settings(&ini).is_empty(),
            "{ini}"
        );
        let dest_fwd = dest.display().to_string().replace('\\', "/");
        for key in [
            "session.save_path",
            "error_log",
            "upload_tmp_dir",
            "sys_temp_dir",
            "sendmail_path",
            "opcache.file_cache",
            "xdebug.log",
            "xdebug.output_dir",
            "mail.log",
            "soap.wsdl_cache_dir",
        ] {
            let active: Vec<&str> = ini
                .lines()
                .filter(|l| !l.trim_start().starts_with(';') && l.trim_start().starts_with(key))
                .collect();
            assert!(!active.is_empty(), "{key} missing: {ini}");
            assert!(
                active
                    .iter()
                    .all(|l| l.contains(&dest_fwd) && !l.contains(&shared_fwd)),
                "{key}: {active:?}"
            );
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn an_include_path_outside_the_copy_in_php_ini_refuses_the_instance() {
        let (base, source) = isolation_fixture(MAIN, &[]);
        let shared = base.join("shared-lib");
        std::fs::create_dir_all(&shared).unwrap();
        let shared_fwd = shared.display().to_string().replace('\\', "/");
        std::fs::write(
            source.join("php/php.ini"),
            format!("[PHP]\nextension_dir=ext\ninclude_path = \".;{shared_fwd}\"\n"),
        )
        .unwrap();
        let dest = base.join("instance");
        let error = create(&source, &dest, 8181, None).unwrap_err().to_string();
        assert!(
            error.contains("php.ini include_path reaches outside"),
            "{error}"
        );
        assert!(!dest.join(MARKER_FILE).exists());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn php_ini_settings_are_checked_against_the_folder_they_must_stay_in() {
        let dest =
            std::env::temp_dir().join(format!("xampp-ini-problems-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(dest.join("php")).unwrap();
        let fwd = dest.display().to_string().replace('\\', "/");
        let inside = format!(
            "[PHP]\nsession.save_path = \"{fwd}/tmp\"\ninclude_path = \".;{fwd}/php/PEAR\"\n\
             error_log = syslog\nsendmail_path = \"{fwd}/x.exe -t\"\n;xdebug.log = \"E:/live/x.log\"\n"
        );
        assert!(php_ini_problems(&inside, &dest).is_empty());
        let outside = format!(
            "{inside}session.save_path = \"E:/live/sess\"\ninclude_path = \".;E:/live/lib\"\n\
             opcache.file_cache = E:/live/opc ; note\n"
        );
        let problems = php_ini_problems(&outside, &dest).join("\n");
        for key in ["session.save_path", "include_path", "opcache.file_cache"] {
            assert!(
                problems.contains(&format!("php.ini {key} reaches outside")),
                "{problems}"
            );
        }
        std::fs::remove_dir_all(dest).unwrap();
    }

    #[test]
    fn a_session_save_path_with_levels_and_the_opcache_error_log_are_checked() {
        let dest =
            std::env::temp_dir().join(format!("xampp-ini-levels-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(dest.join("php")).unwrap();
        let fwd = dest.display().to_string().replace('\\', "/");
        // PHP writes to the part after the last `;`.
        for value in ["2;E:/sessions", "2;600;E:/sessions"] {
            let ini = format!("[Session]\nsession.save_path = \"{value}\"\n");
            let problems = php_ini_problems(&ini, &dest).join("\n");
            assert!(
                problems.contains("php.ini session.save_path reaches outside"),
                "{value}: {problems}"
            );
        }
        for value in [format!("2;{fwd}/tmp"), format!("2;600;{fwd}/tmp")] {
            let ini = format!("[Session]\nsession.save_path = \"{value}\"\n");
            assert!(php_ini_problems(&ini, &dest).is_empty(), "{value}");
        }
        let opcache = php_ini_problems(
            "[opcache]\nopcache.error_log = E:/live/opcache.log\n",
            &dest,
        )
        .join("\n");
        assert!(
            opcache.contains("php.ini opcache.error_log reaches outside"),
            "{opcache}"
        );
        assert!(php_ini_problems(
            &format!("[opcache]\nopcache.error_log = \"{fwd}/php/logs/opcache.log\"\n"),
            &dest
        )
        .is_empty());
        std::fs::remove_dir_all(dest).unwrap();
    }

    #[test]
    fn an_included_non_conf_file_is_moved_to_the_copy_too() {
        let (base, source) = isolation_fixture(
            &format!("{MAIN}Include conf/extra/sites.vhosts\n"),
            &[(
                "extra/sites.vhosts",
                "ErrorLog \"{SRC}/apache/logs/site.log\"\n",
            )],
        );
        let dest = base.join("instance");
        create(&source, &dest, 8181, None).unwrap();
        let copied = std::fs::read_to_string(dest.join("apache/conf/extra/sites.vhosts")).unwrap();
        let dest_fwd = dest.display().to_string().replace('\\', "/");
        assert_eq!(
            copied,
            format!("ErrorLog \"{dest_fwd}/apache/logs/site.log\"\n")
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn wildcards_match_whole_names_without_case() {
        assert!(wildcard_match("site-*.conf", "SITE-a.CONF"));
        assert!(wildcard_match("?.conf", "a.conf"));
        assert!(!wildcard_match("site-*.conf", "site-a.vhosts"));
        assert!(!wildcard_match("*.conf", "a.conf.bak"));
    }

    #[test]
    fn copy_listens_on_loopback_only_without_ssl() {
        let conf = "ServerRoot \"C:/t/apache\"\nListen 80\n#Listen 12.34.56.78:80\nListen 443\n\
                    Include conf/extra/httpd-xampp.conf\nInclude conf/extra/httpd-ssl.conf\n";
        let kept = isolate_httpd_conf(conf, 8181, true);
        assert!(
            kept.lines()
                .any(|l| l == "Include conf/extra/httpd-ssl.conf"),
            "{kept}"
        );
        let ssl = isolate_ssl_conf(
            "Listen 443\n#Listen 8443\n<VirtualHost _default_:443>\n</VirtualHost>\n",
            8443,
        );
        assert_eq!(
            ssl,
            "Listen 127.0.0.1:8443\n# test instance: Listen 443\n#Listen 8443\n<VirtualHost _default_:8443>\n</VirtualHost>\n"
        );
        let out = isolate_httpd_conf(conf, 8181, false);
        let active: Vec<&str> = out
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect();
        assert_eq!(
            active,
            [
                "ServerRoot \"C:/t/apache\"",
                "Listen 127.0.0.1:8181",
                "Include conf/extra/httpd-xampp.conf"
            ]
        );
    }

    #[test]
    fn creating_refuses_an_existing_folder_and_low_ports() {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-instance-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let source = root.join("xampp");
        for d in ["apache", "mysql", "php", "htdocs"] {
            std::fs::create_dir_all(source.join(d)).unwrap();
        }
        let taken = root.join("taken");
        std::fs::create_dir_all(&taken).unwrap();
        assert!(create(&source, &taken, 8181, None).is_err());
        assert!(create(&source, &root.join("fresh"), 80, None).is_err());
        assert!(
            create(&source, &source.join("inside"), 8181, None).is_err(),
            "can't be inside the source"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A stand-in `httpd` that never finishes: the check gives up with a
    /// refusal instead of hanging the job.
    #[cfg(windows)]
    #[test]
    fn a_hung_httpd_check_is_a_refusal_not_a_hang() {
        let root =
            std::env::temp_dir().join(format!("xampp-httpd-hang-{:016x}", rand::random::<u64>()));
        let bin = root.join("apache").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fake = bin.join("httpd.cmd");
        std::fs::write(&fake, "@ping -n 30 127.0.0.1 >nul\r\n").unwrap();
        let started = std::time::Instant::now();
        let error = run_httpd_with_timeout(
            &fake,
            &root,
            None,
            "-t",
            std::time::Duration::from_millis(500),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("Apache's configuration check (httpd -t) didn't finish"),
            "{error}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&root);
    }
}
