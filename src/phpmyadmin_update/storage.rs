//! Read-only configuration-storage qualification. Only the fixed probe below
//! runs: config.inc.php and phpMyAdmin application code are never evaluated.
use super::{
    artifact,
    config::{Config, Literal},
    inventory::{Finding, Level},
    prepare,
};
use crate::{
    component_version::{range_contains, ComponentVersion},
    error::Result,
    MigrateError,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const PROBE: &str = include_str!("storage_probe.php");
const TABLE_KEYS: &[(&str, &str)] = &[
    ("bookmark", "bookmarktable"),
    ("column_info", "column_info"),
    ("history", "history"),
    ("pdf_pages", "pdf_pages"),
    ("recent", "recent"),
    ("favorite", "favorite"),
    ("table_uiprefs", "table_uiprefs"),
    ("relation", "relation"),
    ("table_coords", "table_coords"),
    ("table_info", "table_info"),
    ("tracking", "tracking"),
    ("userconfig", "userconfig"),
    ("users", "users"),
    ("usergroups", "usergroups"),
    ("navigationhiding", "navigationhiding"),
    ("savedsearches", "savedsearches"),
    ("central_columns", "central_columns"),
    ("designer_settings", "designer_settings"),
    ("export_templates", "export_templates"),
];

pub struct StorageOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub version: &'a str,
    /// Optional fallback for cookie auth without a configured control user.
    /// Never placed in settings, command arguments, reports or disk files.
    pub root_password: Option<&'a str>,
}

#[derive(Serialize)]
pub struct StorageReport {
    pub target_version: String,
    pub storage_configured: bool,
    pub storage_checked: bool,
    pub storage_passed: bool,
    pub control_user_checked: bool,
    pub database_version: Option<String>,
    pub skip_name_resolve: Option<bool>,
    pub checked_tables: usize,
    /// Release table identities, never user-configured credentials or SQL.
    pub missing_tables: Vec<String>,
    pub unreadable_tables: Vec<String>,
    /// Numeric database errors by release table identity; never raw server messages.
    pub table_error_codes: BTreeMap<String, u32>,
    pub inactive_settings: Vec<String>,
    pub missing_table_sql: Vec<String>,
    pub findings: Vec<Finding>,
    pub ready_to_switch: bool,
}

// Deliberately private, with no Debug. Serialization is only to the probe's
// stdin, never persisted. Public reports select non-secret fields explicitly.
#[derive(Serialize)]
struct Request {
    host: String,
    port: u16,
    user: String,
    password: String,
    database: String,
    tables: Vec<String>,
    /// This install's data folder; the server must report it as `@@datadir`.
    data_dir: String,
}
struct Plan {
    request: Request,
    release_tables: Vec<String>,
    inactive: Vec<String>,
    control: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeReply {
    ok: bool,
    php_version: String,
    version: Option<String>,
    skip_name_resolve: Option<bool>,
    tables: Vec<String>,
    #[serde(default)]
    table_error_codes: Vec<Option<u32>>,
    /// The server answering didn't report this install's data folder and
    /// port for the requested account; no table was read.
    #[serde(default)]
    wrong_server: bool,
}

fn blocked(message: &str) -> MigrateError {
    MigrateError::GateBlocked(message.into())
}

/// Another database server answered on this install's address: the storage
/// probe and missing-table creation both refuse with this.
pub(crate) fn wrong_server(host: &str, port: u16, data_dir: &str, outcome: &str) -> MigrateError {
    blocked(&format!(
        "the database answering on {host}:{port} is not this XAMPP's MariaDB (it doesn't report the data \
         folder {data_dir} and port {port} for the account used); {outcome}. Stop the other database server \
         and start this install's MariaDB, then check storage again"
    ))
}
fn finding(level: Level, message: &str) -> Finding {
    Finding {
        level,
        message: message.into(),
    }
}

pub fn check(options: StorageOptions<'_>) -> Result<StorageReport> {
    artifact::archive_name(options.version)?;
    let root = crate::php_update::inventory::resolve_xampp_root(options.xampp_root)?;
    crate::safety_io::separate(&root, options.work_root)?;
    crate::safety_io::require_supported_paths(&root, options.work_root)?;
    let _root = crate::safety_io::operation_lock(&root)?;
    let _work = crate::work_root_guard::assert_independent_work_root_access(
        options.work_root,
        "check phpMyAdmin configuration storage",
    )?;
    crate::component_swap::ensure_no_other_update(
        options.work_root,
        crate::component_swap::Component::PhpMyAdmin,
    )?;
    let report_path =
        artifact::work_path(options.work_root, "reports/phpmyadmin-storage-check.json")?;
    if report_path.exists() {
        std::fs::remove_file(&report_path)?;
    }
    crate::jobs::check_cancelled()?;
    let (marker, pin) = prepare::verified_preparation(&root, options.work_root, options.version)?;
    let text = std::fs::read_to_string(marker.prepared_dir.join("config.inc.php"))?;
    let config = Config::parse(&text).map_err(|e| blocked(&e.to_string()))?;
    let raw = artifact::download_with_mode(options.work_root, options.version, true)?;
    let tables = prepare::table_names(&raw.extracted_dir)?;
    let mut report = blank_report(options.version);
    report.storage_configured = !text_value(&config, "pmadb", "")?.is_empty();
    if !report.storage_configured {
        report.storage_checked = true;
        report.storage_passed = true;
        report.findings.push(finding(Level::Info, "Configuration storage is not configured. No database connection was made; storage is not applicable."));
    } else if let Some(plan) = plan(&root, &config, &tables, options.root_password)? {
        crate::jobs::report_progress("Checking configuration-storage tables using SELECT only");
        let reply = run_probe(&root, options.work_root, &plan.request)?;
        if reply.wrong_server {
            let r = &plan.request;
            return Err(wrong_server(
                &r.host,
                r.port,
                &r.data_dir,
                "storage was not checked",
            ));
        }
        report = evaluate(
            options.version,
            &marker.website_php,
            &pin.release.mysql_versions,
            &plan,
            reply,
        )?;
    } else {
        report.findings.push(finding(Level::Blocker, "Storage was not checked: no control user or config-auth account is configured. Supply the root password for this check only, or configure a control account."));
    }
    marker.verify_files_and_source()?;
    if !report.missing_tables.is_empty() {
        report.missing_table_sql = super::schema::create_statements(
            &std::fs::read_to_string(raw.extracted_dir.join("sql/create_tables.sql"))?,
            &config,
            &report.missing_tables,
        )?;
    }
    crate::jobs::check_cancelled()?;
    crate::safety_io::atomic_write(&report_path, &serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

fn blank_report(version: &str) -> StorageReport {
    StorageReport {
        target_version: version.into(),
        storage_configured: false,
        storage_checked: false,
        storage_passed: false,
        control_user_checked: false,
        database_version: None,
        skip_name_resolve: None,
        checked_tables: 0,
        missing_tables: vec![],
        unreadable_tables: vec![],
        table_error_codes: BTreeMap::new(),
        inactive_settings: vec![],
        missing_table_sql: vec![],
        findings: vec![],
        ready_to_switch: false,
    }
}

pub(crate) fn text_value<'a>(config: &'a Config, key: &str, default: &'a str) -> Result<&'a str> {
    match config.value(true, key) {
        None => Ok(default),
        Some(Literal::Text(s)) => Ok(s),
        _ => Err(blocked("a database connection or storage setting is not a plain string; its value was not logged")),
    }
}
fn port_value(config: &Config, key: &str, default: u16) -> Result<u16> {
    let port = match config.value(true, key) {
        None => Some(default),
        Some(Literal::Text(s)) if s.is_empty() => Some(default),
        Some(Literal::Text(s)) => s.parse().ok(),
        Some(Literal::Number(n)) => u16::try_from(*n).ok(),
        _ => None,
    };
    port.filter(|p| *p > 0)
        .ok_or_else(|| blocked("a phpMyAdmin database port is invalid"))
}
fn valid_identifier(value: &str) -> bool {
    !value.is_empty() && value.chars().count() <= 64 && !value.chars().any(char::is_control)
}

pub(crate) fn table_key(table: &str) -> Option<&'static str> {
    TABLE_KEYS
        .iter()
        .find(|(suffix, _)| table == format!("pma__{suffix}"))
        .map(|(_, key)| *key)
}

pub(crate) fn local_connection(root: &Path, config: &Config) -> Result<(String, u16)> {
    let confidence = crate::production_endpoints::endpoint_confidence(root);
    if !confidence.mariadb_config_found || confidence.mariadb_needs_manual_review {
        return Err(blocked(
            "MariaDB's endpoint configuration requires manual review before connecting",
        ));
    }
    // Reuse the existing endpoint validation policy without starting a client
    // or creating a password file. Explicit probe credentials go through stdin.
    crate::production_endpoints::configure_client(
        &mut crate::platform::command("mysql.exe"),
        root,
        None,
    )?;
    let endpoint = crate::production_endpoints::parse_mariadb_endpoint(root);
    let main_host = text_value(config, "host", "localhost")?;
    let control_host = text_value(config, "controlhost", "")?;
    let host = if control_host.is_empty() {
        main_host
    } else {
        control_host
    };
    if ![main_host, host]
        .iter()
        .all(|h| matches!(*h, "localhost" | "127.0.0.1" | "::1"))
        || !text_value(config, "socket", "")?.is_empty()
        || !matches!(text_value(config, "connect_type", "tcp")?, "" | "tcp")
    {
        return Err(blocked(
            "storage checks require a local TCP endpoint without custom sockets",
        ));
    }
    let port = port_value(config, "port", 3306)?;
    let control_port = port_value(config, "controlport", port)?;
    if port != endpoint.port || control_port != port {
        return Err(blocked("phpMyAdmin's main/control port differs from MariaDB's endpoint; review it before connecting"));
    }
    let host = if host == "::1" { "::1" } else { "127.0.0.1" };
    let address: std::net::IpAddr = host.parse().unwrap();
    if (!endpoint.host.is_unspecified() && endpoint.host != address)
        || endpoint.host.is_ipv6() != address.is_ipv6()
    {
        return Err(blocked("phpMyAdmin's local address differs from MariaDB's bind address; review it before connecting"));
    }
    if config.value(true, "ssl").is_some() && config.boolean(true, "ssl") != Some(false) {
        return Err(blocked("TLS database connections require manual qualification; the storage probe will not downgrade them"));
    }
    for key in [
        "ssl_key",
        "ssl_cert",
        "ssl_ca",
        "ssl_ca_path",
        "ssl_ciphers",
    ] {
        if !text_value(config, key, "")?.is_empty() {
            return Err(blocked(
                "custom TLS database settings require manual qualification",
            ));
        }
    }
    Ok((host.into(), port))
}

fn plan(
    root: &Path,
    config: &Config,
    required: &BTreeSet<String>,
    root_password: Option<&str>,
) -> Result<Option<Plan>> {
    let (host, port) = local_connection(root, config)?;
    let database = text_value(config, "pmadb", "")?;
    if !valid_identifier(database) || required.is_empty() {
        return Err(blocked(
            "configuration storage has an invalid database name or no recognized release tables",
        ));
    }
    let mut release_tables = Vec::new();
    let mut actual_tables = Vec::new();
    let mut inactive = Vec::new();
    for table in required {
        let key = TABLE_KEYS
            .iter()
            .find(|(suffix, _)| table == &format!("pma__{suffix}"))
            .map(|(_, key)| *key)
            .ok_or_else(|| {
                blocked(
                    "the release defines an unrecognized storage table; review its schema manually",
                )
            })?;
        let configured = text_value(config, key, "")?;
        let actual = if configured.is_empty() {
            inactive.push(key.into());
            table.as_str()
        } else {
            configured
        };
        if !valid_identifier(actual) {
            return Err(blocked(
                "a configured storage table name is invalid; its value was not logged",
            ));
        }
        release_tables.push(table.clone());
        actual_tables.push(actual.into());
    }
    let control_user = text_value(config, "controluser", "")?;
    let control = !control_user.is_empty();
    let (user, password) = if control {
        (control_user, text_value(config, "controlpass", "")?)
    } else if text_value(config, "auth_type", "cookie")? == "config" {
        (
            text_value(config, "user", "root")?,
            text_value(config, "password", "")?,
        )
    } else if let Some(password) = root_password {
        ("root", password)
    } else {
        return Ok(None);
    };
    if user.is_empty()
        || user.len() > 1024
        || password.len() > 16384
        || user.contains('\0')
        || password.contains('\0')
    {
        return Err(blocked("database credentials cannot be safely represented for the probe; their values were not logged"));
    }
    Ok(Some(Plan {
        request: Request {
            host,
            port,
            user: user.into(),
            password: password.into(),
            database: database.into(),
            tables: actual_tables,
            data_dir: super::schema::expected_data_dir(root),
        },
        release_tables,
        inactive,
        control,
    }))
}

fn evaluate(
    version: &str,
    website_php: &str,
    db_range: &str,
    plan: &Plan,
    reply: ProbeReply,
) -> Result<StorageReport> {
    if reply.php_version != website_php {
        return Err(blocked("the storage probe's PHP version differs from the prepared website PHP; check and prepare again"));
    }
    let mut report = blank_report(version);
    report.storage_configured = true;
    report.inactive_settings = plan.inactive.clone();
    if !reply.ok {
        report.findings.push(finding(Level::Blocker, "The storage probe could not connect or read server metadata. Verify the account, TCP grant and endpoint; no server errors or credentials were recorded."));
        return Ok(report);
    }
    if reply.tables.len() != plan.release_tables.len()
        || reply.skip_name_resolve.is_none()
        || (!reply.table_error_codes.is_empty()
            && reply.table_error_codes.len() != reply.tables.len())
    {
        return Err(blocked(
            "the storage probe returned incomplete validation evidence",
        ));
    }
    let raw_version = reply
        .version
        .as_deref()
        .ok_or_else(|| blocked("the storage probe did not return a database version"))?;
    let db = ComponentVersion::parse(raw_version.strip_prefix("5.5.5-").unwrap_or(raw_version))
        .ok_or_else(|| blocked("the storage probe returned an unrecognized database version"))?;
    report.database_version = Some(format!("{}.{}.{}", db.major, db.minor, db.patch));
    report.skip_name_resolve = reply.skip_name_resolve;
    report.control_user_checked = plan.control;
    report.storage_checked = true;
    report.checked_tables = reply.tables.len();
    for (index, (table, state)) in plan.release_tables.iter().zip(reply.tables).enumerate() {
        if !reply.table_error_codes.is_empty() {
            match reply.table_error_codes[index] {
                None if state == "ok" => (),
                Some(code)
                    if code > 0
                        && code <= 65535
                        && state != "ok"
                        && ((code == 1146) == (state == "missing")) =>
                {
                    report.table_error_codes.insert(table.clone(), code);
                }
                _ => {
                    return Err(blocked(
                        "the storage probe returned inconsistent database error codes",
                    ))
                }
            }
        }
        match state.as_str() {
            "ok" => (),
            "missing" => report.missing_tables.push(table.clone()),
            "denied" => report.unreadable_tables.push(table.clone()),
            _ => {
                return Err(blocked(
                    "the storage probe returned an unrecognized table result",
                ))
            }
        }
    }
    if !report.missing_tables.is_empty() {
        report.findings.push(finding(Level::Blocker, "Some target-release storage tables are missing. No CREATE or ALTER statements were executed."));
    }
    if !report.unreadable_tables.is_empty() {
        let codes: BTreeSet<_> = report
            .table_error_codes
            .iter()
            .filter(|(table, _)| report.unreadable_tables.contains(table))
            .map(|(_, code)| code.to_string())
            .collect();
        let detail = if codes.is_empty() {
            String::new()
        } else {
            format!(
                " Database error codes: {}. No raw server messages or credentials were recorded.",
                codes.into_iter().collect::<Vec<_>>().join(", ")
            )
        };
        report.findings.push(finding(Level::Blocker, &format!("Some storage tables could not be read with the selected account. Use Repair storage access for permission failures; engine or schema failures remain blocked until resolved.{detail}")));
    }
    let compatible = range_contains(db_range, &db) == Some(true);
    if !compatible {
        report.findings.push(finding(Level::Blocker, "The database version is outside the target release's recorded range, or that range is unknown."));
    }
    if !plan.inactive.is_empty() {
        report.findings.push(finding(Level::Warning, "Some storage features have no configured table name. Their standard table names were checked; those features remain disabled in the preserved configuration."));
    }
    if plan.control && plan.request.password.is_empty() {
        report.findings.push(finding(Level::Warning, "The control user connected without a password. Keep its TCP grants and name-resolution behavior under review; no server settings were changed."));
    }
    if !plan.control {
        report.findings.push(finding(Level::Warning, "Tables were checked with the config-auth account or supplied root credentials. No separate control user is configured or qualified."));
    }
    report.storage_passed =
        report.missing_tables.is_empty() && report.unreadable_tables.is_empty() && compatible;
    if report.storage_passed {
        report.findings.push(finding(Level::Info, "Required storage tables accept SELECT with the selected account. No table contents were retrieved and no database writes were issued. Authenticated browser login and switch readiness remain unverified."));
    }
    Ok(report)
}

struct ProbeFile(std::path::PathBuf);
impl Drop for ProbeFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run_probe(root: &Path, work: &Path, request: &Request) -> Result<ProbeReply> {
    let path = artifact::work_path(
        work,
        &format!(
            "phpmyadmin-probes/storage-{:016x}.php",
            rand::random::<u64>()
        ),
    )?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let guard = ProbeFile(path);
    file.write_all(PROBE.as_bytes())?;
    drop(file);
    let mut command = crate::platform::command(root.join("php/php.exe"));
    command
        .arg("-n")
        .arg("-d")
        .arg(format!("extension_dir={}", root.join("php/ext").display()))
        .args([
            "-d",
            "extension=mysqli",
            "-d",
            "display_errors=0",
            "-d",
            "log_errors=0",
            "-f",
        ])
        .arg(&guard.0)
        .env("PHP_INI_SCAN_DIR", "")
        .env_remove("MYSQL_PWD")
        .env_remove("XAMPP_TOOLBOX_DB_PASSWORD")
        .current_dir(guard.0.parent().unwrap());
    let input = serde_json::to_vec(request)?;
    if input.len() > 65536 {
        return Err(blocked("the storage probe input exceeds its size limit"));
    }
    let output = run_bounded(&mut command, input, Duration::from_secs(30))?;
    serde_json::from_slice(&output).map_err(|_| {
        blocked("the storage probe did not return valid evidence; no output was recorded")
    })
}

pub(crate) fn run_bounded(
    command: &mut Command,
    input: Vec<u8>,
    timeout: Duration,
) -> Result<Vec<u8>> {
    crate::jobs::check_cancelled()?;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| blocked("could not start the isolated storage probe"))?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    fn drain(mut pipe: impl Read) -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        pipe.by_ref()
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        std::io::copy(&mut pipe, &mut std::io::sink())?;
        Ok(bytes)
    }
    let out = std::thread::spawn(move || drain(stdout));
    let err = std::thread::spawn(move || drain(stderr));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Err(e) = crate::jobs::check_cancelled() {
            break Err(e);
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => (),
            Err(_) => break Err(blocked("could not inspect the storage probe process")),
        }
        if Instant::now() >= deadline {
            break Err(blocked("the storage probe timed out"));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if status.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    let written = writer.join();
    let output = out.join();
    let errors = err.join();
    let status = status?;
    if !status.success() {
        return Err(blocked(
            "the storage probe failed; no process output was recorded",
        ));
    }
    if !matches!(written, Ok(Ok(()))) {
        return Err(blocked(
            "could not deliver private input to the storage probe",
        ));
    }
    let output = output
        .ok()
        .and_then(std::result::Result::ok)
        .ok_or_else(|| blocked("could not read storage probe evidence"))?;
    let errors = errors
        .ok()
        .and_then(std::result::Result::ok)
        .ok_or_else(|| blocked("could not inspect storage probe errors"))?;
    if output.len() > 1024 * 1024 || !errors.is_empty() {
        return Err(blocked(
            "the storage probe emitted errors or exceeded its output limit; no output was recorded",
        ));
    }
    Ok(output)
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;
