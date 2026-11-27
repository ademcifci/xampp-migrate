//! Read-only PHP check (P1). Changes nothing on disk except the report it
//! writes under the work folder.

use chrono::{DateTime, Local, NaiveDate, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::support::{assess, load_support, SecurityStatus};
use super::PhpVersion;
use crate::error::{MigrateError, Result};

/// Marks where the probe's JSON starts in `php.exe` output, so startup
/// warnings printed before it can be told apart.
const PROBE_MARKER: &str = "@@XAMPP_TOOLBOX_PHP_PROBE@@";

/// The probe script passed to `php.exe -r`. Single quotes only, so Windows
/// argument quoting can't change it.
const PROBE_SCRIPT: &str = "$r=['version'=>PHP_VERSION,'zts'=>(bool)PHP_ZTS,'int_size'=>PHP_INT_SIZE,\
'ini'=>php_ini_loaded_file(),'extension_dir'=>ini_get('extension_dir'),'scanned_ini_files'=>php_ini_scanned_files(),'extensions'=>get_loaded_extensions(),\
'zend_extensions'=>get_loaded_extensions(true)];echo PHP_EOL,'@@XAMPP_TOOLBOX_PHP_PROBE@@',json_encode($r);";

/// Only the first few health targets (the loopback root and dashboard URLs)
/// are asked: one PHP serves them all, and this is a quick read-only check.
const MAX_WEBSITE_PROBES: usize = 4;
const WEBSITE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize)]
pub struct PhpCheckReport {
    pub created_at: DateTime<Utc>,
    pub xampp_root: PathBuf,
    pub php_dir: PathBuf,
    pub cli: Option<PhpCli>,
    pub cli_error: Option<String>,
    pub apache: ApacheWiring,
    pub apache_service: Option<String>,
    pub apache_service_error: Option<String>,
    pub website: Vec<WebsiteProbe>,
    /// The PHP version every responding website probe agreed on.
    pub website_php: Option<String>,
    pub security: Option<SecurityStatus>,
    pub phpmyadmin_version: Option<String>,
    pub findings: Vec<PhpFinding>,
    /// No blockers: a PHP-only update can be offered for this install.
    pub update_supported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhpCli {
    pub version: String,
    pub thread_safe: bool,
    pub x64: bool,
    /// From `php -v`, e.g. `Visual C++ 2019`.
    pub compiler: Option<String>,
    pub ini_file: Option<PathBuf>,
    #[serde(default)]
    pub extension_dir: Option<String>,
    #[serde(default)]
    pub scanned_ini_files: Option<String>,
    pub extensions: Vec<String>,
    pub zend_extensions: Vec<String>,
    /// Anything PHP printed while starting (failed extension loads,
    /// deprecated settings). Empty on a clean start.
    pub startup_messages: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApacheWiring {
    pub kind: WiringKind,
    /// Config file with the `LoadModule` line for PHP.
    pub config_file: Option<PathBuf>,
    pub module_name: Option<String>,
    pub module_path: Option<String>,
    pub load_files: Vec<String>,
    pub php_ini_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WiringKind {
    /// XAMPP's own `LoadModule php_module ".../php/php8apache2_4.dll"`.
    Standard,
    /// PHP 7's `php7_module`: the PHP-only update doesn't handle 7 → 8.
    Php7,
    /// Anything else (CGI/FastCGI handler, several PHP modules, a module
    /// outside the XAMPP `php` folder).
    Nonstandard {
        reason: String,
    },
    NotFound,
}

#[derive(Debug, Clone, Serialize)]
pub struct WebsiteProbe {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_header: Option<String>,
    pub status: Option<u16>,
    /// `PHP/x.y.z` from the `Server` header (added by the loaded PHP module).
    pub server_php: Option<String>,
    /// `PHP/x.y.z` from `X-Powered-By`.
    pub powered_by_php: Option<String>,
    pub error: Option<String>,
}

impl WebsiteProbe {
    pub fn reported_php(&self) -> Option<&str> {
        self.server_php
            .as_deref()
            .or(self.powered_by_php.as_deref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingLevel {
    /// Stops a PHP-only update.
    Blocker,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct PhpFinding {
    pub level: FindingLevel,
    pub message: String,
}

/// The given folder if it looks like XAMPP, or the auto-detected one.
pub(crate) fn resolve_xampp_root(xampp_root: Option<&Path>) -> Result<PathBuf> {
    match xampp_root {
        Some(p) if crate::discover::is_probable_xampp(p) => Ok(p.to_path_buf()),
        Some(p) => Err(MigrateError::InstallNotFound(p.display().to_string())),
        None => crate::discover::auto_detect_root(),
    }
}

pub fn run_php_check(xampp_root: Option<&Path>, work_root: &Path) -> Result<PhpCheckReport> {
    let root = resolve_xampp_root(xampp_root)?;
    let php_dir = root.join("php");
    let (cli, cli_error) = match probe_cli(&php_dir.join("php.exe")) {
        Ok(cli) => (Some(cli), None),
        Err(e) => (None, Some(e.to_string())),
    };
    crate::jobs::check_cancelled()?;
    let apache = read_apache_wiring(&root);
    let (apache_service, apache_service_error) =
        if let Some(instance) = super::test_instance::load(&root) {
            (
                Some(format!(
                    "test instance, run as a process on port {}",
                    instance.port
                )),
                None,
            )
        } else {
            match crate::services::resolve_production_apache_service(&root) {
                Ok(name) => (Some(name), None),
                Err(e) => (None, Some(e.to_string())),
            }
        };
    let targets: Vec<_> = crate::health::health_targets(&root, work_root)?
        .into_iter()
        .take(MAX_WEBSITE_PROBES)
        .collect();
    let website = probe_website(&targets);
    let website_php = agreed_website_php(&website);
    let today = Local::now().date_naive();
    let security = cli
        .as_ref()
        .and_then(|c| PhpVersion::parse(&c.version))
        .map(|v| assess(&v, &load_support(work_root), today));
    let phpmyadmin_version = phpmyadmin_version(&root);

    let mut report = PhpCheckReport {
        created_at: Utc::now(),
        xampp_root: root,
        php_dir,
        cli,
        cli_error,
        apache,
        apache_service,
        apache_service_error,
        website,
        website_php,
        security,
        phpmyadmin_version,
        findings: Vec::new(),
        update_supported: false,
    };
    report.findings = findings(&report, today);
    if let Some(message) = super::support::override_problem(work_root) {
        report.findings.push(PhpFinding {
            level: FindingLevel::Warning,
            message,
        });
    }
    if let Some(message) = php_folder_link_blocker(&report.xampp_root) {
        report.findings.push(PhpFinding {
            level: FindingLevel::Blocker,
            message,
        });
    }
    if let Some(message) = crate::component_swap::leftover_warning(&report.xampp_root) {
        report.findings.push(PhpFinding {
            level: FindingLevel::Warning,
            message,
        });
    }
    report.update_supported = !report
        .findings
        .iter()
        .any(|f| f.level == FindingLevel::Blocker);
    Ok(report)
}

/// A `php` folder that is itself a junction or symbolic link. The switch
/// renames the link and writes a real folder in its place, so PHP would
/// silently move to the install's drive and the folder the link points to
/// would be left out of date (pass 31 L1).
pub(crate) fn php_folder_link_blocker(root: &Path) -> Option<String> {
    let php = root.join("php");
    crate::cutover::is_link(&php).then(|| {
        format!(
            "{} is a junction or symbolic link. The update renames this folder, so it would move the link and put the new PHP on this drive, leaving the folder the link points to out of date. Run it on a real folder instead",
            php.display()
        )
    })
}

pub fn write_php_check_report(report: &PhpCheckReport, work_root: &Path) -> Result<PathBuf> {
    let dir = work_root.join("reports");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("php-check.json");
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(report)?)?;
    Ok(path)
}

/// `php -v` of `xampp_root\php\php.exe`, for quick warnings that don't
/// need the full check.
pub fn installed_php_version(xampp_root: &Path) -> Option<PhpVersion> {
    let exe = xampp_root.join("php").join("php.exe");
    if !exe.is_file() {
        return None;
    }
    let out = crate::platform::output_with_timeout(
        crate::platform::command(&exe).args(["-d", "log_errors=0", "-v"]),
        crate::platform::SHORT_TIMEOUT,
    )
    .ok()?;
    PhpVersion::from_php_v(&String::from_utf8_lossy(&out.stdout))
}

/// Production's `php.exe`, read-only: `log_errors=0` so a startup problem
/// can't append to XAMPP's `php_error_log`.
fn probe_cli(php_exe: &Path) -> Result<PhpCli> {
    probe_php(php_exe, &[], None)
}

/// `PATH` and working folder for running a PHP that isn't installed yet as
/// if it were (see `prepare::test_path_env`).
pub(crate) struct ProbeEnv<'a> {
    pub path: std::ffi::OsString,
    pub cwd: &'a Path,
}

/// Runs the probe script with `php.exe`, `extra_args` going before it (for
/// example `-c <ini>`). Startup messages are shown on the console rather
/// than logged, so they're captured and nothing is written.
pub(crate) fn probe_php(
    php_exe: &Path,
    extra_args: &[&str],
    env: Option<&ProbeEnv>,
) -> Result<PhpCli> {
    probe_php_with_timeout(php_exe, extra_args, env, crate::platform::SHORT_TIMEOUT)
}

fn probe_php_with_timeout(
    php_exe: &Path,
    extra_args: &[&str],
    env: Option<&ProbeEnv>,
    timeout: std::time::Duration,
) -> Result<PhpCli> {
    if !php_exe.is_file() {
        return Err(MigrateError::Other(format!(
            "{} not found",
            php_exe.display()
        )));
    }
    let command = |args: &[&str]| {
        let mut cmd = crate::platform::command(php_exe);
        if let Some(env) = env {
            cmd.env("PATH", &env.path).current_dir(env.cwd);
        }
        cmd.args(extra_args).args(args);
        cmd
    };
    let out = crate::platform::output_with_timeout(
        &mut command(&[
            "-d",
            "log_errors=0",
            "-d",
            "display_startup_errors=1",
            "-r",
            PROBE_SCRIPT,
        ]),
        timeout,
    )
    .map_err(|e| MigrateError::Other(format!("PHP probe {} failed: {e}", php_exe.display())))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let (before, json) = stdout.split_once(PROBE_MARKER).ok_or_else(|| {
        MigrateError::Other(format!(
            "php.exe didn't run the probe (exit {:?}): {}",
            out.status.code(),
            first_lines(&format!("{stdout}{stderr}"), 5)
        ))
    })?;
    let probe: CliProbe = serde_json::from_str(json.trim())?;
    let startup_messages = before
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    let version_output =
        crate::platform::output_with_timeout(&mut command(&["-d", "log_errors=0", "-v"]), timeout)
            .map_err(|e| {
                MigrateError::Other(format!(
                    "PHP version probe {} failed: {e}",
                    php_exe.display()
                ))
            })?;
    let version_output = String::from_utf8_lossy(&version_output.stdout);
    let build = parse_build_line(&version_output);
    Ok(PhpCli {
        version: probe.version,
        thread_safe: probe.zts,
        x64: build.as_ref().map(|b| b.x64).unwrap_or(probe.int_size == 8),
        compiler: build.and_then(|b| b.compiler),
        ini_file: probe.ini.filter(|s| !s.is_empty()).map(PathBuf::from),
        extension_dir: probe.extension_dir,
        scanned_ini_files: probe.scanned_ini_files,
        extensions: probe.extensions,
        zend_extensions: probe.zend_extensions,
        startup_messages,
    })
}

#[derive(Deserialize)]
struct CliProbe {
    version: String,
    zts: bool,
    int_size: u32,
    /// `php_ini_loaded_file()` returns `false` when no ini was loaded.
    #[serde(deserialize_with = "string_or_false")]
    ini: Option<String>,
    #[serde(default)]
    extension_dir: Option<String>,
    #[serde(default, deserialize_with = "string_or_false")]
    scanned_ini_files: Option<String>,
    extensions: Vec<String>,
    zend_extensions: Vec<String>,
}

fn string_or_false<'de, D>(d: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => Some(s),
        _ => None,
    })
}

struct BuildLine {
    compiler: Option<String>,
    x64: bool,
}

/// `PHP 8.2.12 (cli) (built: ...) (ZTS Visual C++ 2019 x64)`.
fn parse_build_line(version_output: &str) -> Option<BuildLine> {
    let re = Regex::new(r"\((?:ZTS|NTS)(?: DEBUG)? (Visual C\+\+ \d+)? ?(x64|x86)\)").unwrap();
    let caps = re.captures(version_output)?;
    Some(BuildLine {
        compiler: caps.get(1).map(|m| m.as_str().to_string()),
        x64: &caps[2] == "x64",
    })
}

fn first_lines(text: &str, n: usize) -> String {
    text.lines().take(n).collect::<Vec<_>>().join(" | ")
}

/// Reads every `.conf` under `apache\conf` for the directives that load PHP.
pub fn read_apache_wiring(root: &Path) -> ApacheWiring {
    match read_apache_wiring_checked(root) {
        Ok(wiring) => wiring,
        Err(error) => ApacheWiring {
            kind: WiringKind::Nonstandard {
                reason: format!("Apache configuration could not be fully read: {error}"),
            },
            config_file: None,
            module_name: None,
            module_path: None,
            load_files: Vec::new(),
            php_ini_dir: None,
        },
    }
}

fn read_apache_wiring_checked(root: &Path) -> Result<ApacheWiring> {
    let conf_dir = root.join("apache").join("conf");
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(&conf_dir) {
        let entry = entry.map_err(|error| MigrateError::Other(error.to_string()))?;
        if entry.path_is_symlink() {
            return Err(MigrateError::GateBlocked(format!(
                "configuration link needs review: {}",
                entry.path().display()
            )));
        }
        if entry.file_type().is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("conf"))
        {
            files.push(entry.into_path());
        }
    }
    files.sort();
    let texts: Vec<(PathBuf, String)> = files
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).map_err(|error| {
                MigrateError::Other(format!(
                    "couldn't read {} as UTF-8: {error}",
                    path.display()
                ))
            })?;
            Ok((path, text))
        })
        .collect::<Result<_>>()?;
    let sapi_ini = root.join("php/php-apache2handler.ini");
    match std::fs::symlink_metadata(&sapi_ini) {
        Ok(_) => {
            return Err(MigrateError::GateBlocked(format!(
                "{} overrides php.ini for Apache and is not supported by PHP-only preparation",
                sapi_ini.display()
            )))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(MigrateError::Other(format!(
                "couldn't inspect {}: {error}",
                sapi_ini.display()
            )))
        }
    }
    Ok(wiring_from_configs(root, &texts))
}

fn wiring_from_configs(root: &Path, configs: &[(PathBuf, String)]) -> ApacheWiring {
    let load_module = Regex::new(r#"(?i)^\s*LoadModule\s+(\S+)\s+"?([^"]+?)"?\s*$"#).unwrap();
    let load_file = Regex::new(r#"(?i)^\s*LoadFile\s+"?([^"]+?)"?\s*$"#).unwrap();
    let ini_dir = Regex::new(r#"(?i)^\s*PHPINIDir\s+"?([^"]+?)"?\s*$"#).unwrap();
    let cgi_handler =
        Regex::new(r"(?i)^\s*(?:SetHandler|AddHandler|Action)\s+application/x-httpd-php-cgi")
            .unwrap();
    let fcgi =
        Regex::new(r"(?i)^\s*(?:LoadModule\s+fcgid_module|FcgidWrapper|ProxyPassMatch\s.*\.php)")
            .unwrap();

    let mut modules: Vec<(PathBuf, String, String)> = Vec::new();
    let mut load_files = Vec::new();
    let mut php_ini_dir = None;
    let mut php_ini_dirs = Vec::new();
    let mut other_handlers = Vec::new();
    for (file, text) in configs {
        for line in text.lines() {
            if line.trim_start().starts_with('#') {
                continue;
            }
            if let Some(c) = load_module.captures(line) {
                let name = c[1].to_string();
                if name.to_ascii_lowercase().contains("php") {
                    modules.push((file.clone(), name, c[2].to_string()));
                }
            } else if let Some(c) = load_file.captures(line) {
                load_files.push(c[1].to_string());
            } else if let Some(c) = ini_dir.captures(line) {
                php_ini_dir = Some(c[1].to_string());
                php_ini_dirs.push((file.clone(), c[1].to_string()));
            }
            if cgi_handler.is_match(line) || fcgi.is_match(line) {
                other_handlers.push(format!("{}: {}", file.display(), line.trim()));
            }
        }
    }

    let (config_file, module_name, module_path) = match modules.first() {
        Some((f, n, p)) => (Some(f.clone()), Some(n.clone()), Some(p.clone())),
        None => (None, None, None),
    };
    let kind = if modules.is_empty() {
        if other_handlers.is_empty() {
            WiringKind::NotFound
        } else {
            WiringKind::Nonstandard {
                reason: format!(
                    "PHP runs through CGI/FastCGI: {}",
                    other_handlers.join("; ")
                ),
            }
        }
    } else if modules.len() > 1 {
        WiringKind::Nonstandard {
            reason: format!(
                "{} PHP modules are loaded: {}",
                modules.len(),
                modules
                    .iter()
                    .map(|(_, n, p)| format!("{n} {p}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    } else if !other_handlers.is_empty() {
        WiringKind::Nonstandard {
            reason: format!(
                "a CGI/FastCGI PHP handler is also configured: {}",
                other_handlers.join("; ")
            ),
        }
    } else {
        let (_, name, path) = &modules[0];
        if name.eq_ignore_ascii_case("php7_module") {
            WiringKind::Php7
        } else if !name.eq_ignore_ascii_case("php_module") {
            WiringKind::Nonstandard {
                reason: format!("unexpected PHP module name {name}"),
            }
        } else if !config_path_is(path, root, &["php", "php8apache2_4.dll"]) {
            WiringKind::Nonstandard {
                reason: format!(
                    "the PHP module is loaded from {path}, not from this install's php folder"
                ),
            }
        } else if php_ini_dirs.is_empty() {
            WiringKind::Nonstandard {
                reason: "PHPINIDir is missing; this install's php.ini cannot be verified".into(),
            }
        } else if let Some((file, path)) = php_ini_dirs
            .iter()
            .find(|(_, path)| !config_dir_is(path, root, &["php"]))
        {
            WiringKind::Nonstandard {
                reason: format!(
                    "PHPINIDir {path} in {} must be the absolute path to this install's php folder",
                    file.display()
                ),
            }
        } else {
            WiringKind::Standard
        }
    };
    ApacheWiring {
        kind,
        config_file,
        module_name,
        module_path,
        load_files,
        php_ini_dir,
    }
}

/// True if an Apache config path (`D:/xampp/php/x.dll`, or drive-relative
/// `/xampp/php/x.dll`) names `root\<parts>`. Compared case-insensitively
/// with either slash, as Windows does.
pub(crate) fn config_path_is(raw: &str, root: &Path, parts: &[&str]) -> bool {
    let mut expected = root.to_path_buf();
    for p in parts {
        expected.push(p);
    }
    let norm = |s: &str| s.trim().replace('/', "\\").to_ascii_lowercase();
    let expected = norm(&expected.display().to_string());
    let mut raw = norm(raw);
    if raw.starts_with('\\') && !raw.starts_with("\\\\") {
        let drive: String = expected.chars().take(2).collect();
        raw = format!("{drive}{raw}");
    }
    raw == expected
}

/// Directory settings must be fully qualified: service and CLI current
/// drives/directories can differ. Do not infer a drive for these settings.
fn config_dir_is(raw: &str, root: &Path, parts: &[&str]) -> bool {
    let raw = raw.trim().replace('/', "\\");
    let bytes = raw.as_bytes();
    let absolute = raw.starts_with("\\\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\');
    absolute && config_path_is(raw.trim_end_matches('\\'), root, parts)
}

fn production_cli_path_problems(root: &Path, cli: &PhpCli) -> Vec<String> {
    let mut problems = Vec::new();
    if !cli
        .ini_file
        .as_ref()
        .is_some_and(|path| config_path_is(&path.to_string_lossy(), root, &["php", "php.ini"]))
    {
        problems.push("PHP did not load this install's php/php.ini; check PHPRC and the PHP configuration search path before preparing an update".into());
    }
    if !cli
        .extension_dir
        .as_deref()
        .is_some_and(|path| config_dir_is(path, root, &["php", "ext"]))
    {
        problems.push("PHP extension_dir must be the absolute path to this install's php/ext folder; correct it before preparing an update".into());
    }
    if cli
        .scanned_ini_files
        .as_ref()
        .is_some_and(|files| !files.trim().is_empty())
    {
        problems.push("PHP loads additional scanned INI files; their overrides are not preserved by PHP-only preparation. Consolidate and review the configuration before updating".into());
    }
    problems
}

/// Fresh check before copying/stopping: preparation's isolated ini must not
/// hide production paths or configuration search changes made since prepare.
pub(crate) fn require_production_paths(root: &Path) -> Result<()> {
    let wiring = read_apache_wiring(root);
    let problem = match wiring.kind {
        WiringKind::Standard => None,
        WiringKind::Nonstandard { reason } => Some(reason),
        WiringKind::Php7 => Some("Apache loads PHP 7; use the full upgrade instead".into()),
        WiringKind::NotFound => Some("no Apache configuration loading PHP was found".into()),
    };
    if let Some(reason) = problem {
        return Err(MigrateError::GateBlocked(format!("production PHP wiring could not be verified: {reason}. Run php check and correct it before switching; nothing was stopped")));
    }
    let cli = probe_cli(&root.join("php/php.exe"))?;
    let problems = production_cli_path_problems(root, &cli);
    if !problems.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "{} Nothing was stopped.",
            problems.join(" ")
        )));
    }
    Ok(())
}

pub(crate) fn probe_website(targets: &[crate::health::HttpProbeTarget]) -> Vec<WebsiteProbe> {
    let client = match crate::local_http::client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WEBSITE_PROBE_TIMEOUT)
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return targets
                .iter()
                .map(|t| WebsiteProbe {
                    url: t.url.clone(),
                    host_header: t.host_header.clone(),
                    status: None,
                    server_php: None,
                    powered_by_php: None,
                    error: Some(e.to_string()),
                })
                .collect()
        }
    };
    targets
        .iter()
        .map(|t| {
            let mut req = client.get(&t.url);
            if let Some(host) = &t.host_header {
                req = req.header("Host", host);
            }
            match req.send() {
                Ok(resp) => {
                    let header = |name: &str| {
                        resp.headers()
                            .get(name)
                            .and_then(|v| v.to_str().ok())
                            .and_then(php_version_in_header)
                    };
                    WebsiteProbe {
                        url: t.url.clone(),
                        host_header: t.host_header.clone(),
                        status: Some(resp.status().as_u16()),
                        server_php: header("server"),
                        powered_by_php: header("x-powered-by"),
                        error: None,
                    }
                }
                Err(e) => WebsiteProbe {
                    url: t.url.clone(),
                    host_header: t.host_header.clone(),
                    status: None,
                    server_php: None,
                    powered_by_php: None,
                    error: Some(e.to_string()),
                },
            }
        })
        .collect()
}

/// `8.2.12` from `Apache/2.4.58 (Win64) OpenSSL/3.1.3 PHP/8.2.12` or
/// `PHP/8.2.12`.
fn php_version_in_header(value: &str) -> Option<String> {
    let re = Regex::new(r"(?i)\bPHP/(\d+\.\d+\.\d+(?:-\d+)?)").unwrap();
    re.captures(value).map(|c| c[1].to_string())
}

/// The version every probe that reported one agrees on; `None` if none
/// reported a version or they disagree (the findings say which).
pub(crate) fn agreed_website_php(probes: &[WebsiteProbe]) -> Option<String> {
    let mut versions: Vec<&str> = probes.iter().filter_map(|p| p.reported_php()).collect();
    versions.sort();
    versions.dedup();
    match versions.as_slice() {
        [one] => Some(one.to_string()),
        _ => None,
    }
}

fn phpmyadmin_version(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("phpMyAdmin").join("package.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("version")?.as_str().map(str::to_string)
}

fn findings(r: &PhpCheckReport, today: NaiveDate) -> Vec<PhpFinding> {
    let mut out = Vec::new();
    let mut add = |level, message: String| out.push(PhpFinding { level, message });

    match (&r.cli, &r.cli_error) {
        (Some(cli), _) => {
            for problem in production_cli_path_problems(&r.xampp_root, cli) {
                add(FindingLevel::Blocker, problem);
            }
            let version = PhpVersion::parse(&cli.version);
            if version.is_some_and(|v| v.major < 8) {
                add(
                    FindingLevel::Blocker,
                    format!(
                        "PHP {} is PHP 7. Updating PHP alone only handles PHP 8; use the full upgrade instead.",
                        cli.version
                    ),
                );
            }
            if !cli.thread_safe {
                add(
                    FindingLevel::Blocker,
                    "This PHP is a non-thread-safe build. XAMPP's Apache loads PHP as a module, which needs a thread-safe build.".into(),
                );
            }
            if !cli.x64 {
                add(
                    FindingLevel::Blocker,
                    "This PHP is a 32-bit build. Only 64-bit builds are supported.".into(),
                );
            }
            if cli
                .zend_extensions
                .iter()
                .chain(&cli.extensions)
                .any(|e| e.eq_ignore_ascii_case("xdebug"))
            {
                add(
                    FindingLevel::Info,
                    "Xdebug is loaded, so PHP errors appear in Xdebug's format. The site check after the switch reads that format too.".into(),
                );
            }
            if !cli.startup_messages.is_empty() {
                add(
                    FindingLevel::Warning,
                    format!(
                        "PHP prints messages when it starts: {}. Fix these before updating, or they'll carry over.",
                        cli.startup_messages.join(" | ")
                    ),
                );
            }
        }
        (None, Some(e)) => add(
            FindingLevel::Blocker,
            format!("Couldn't run this install's php.exe: {e}"),
        ),
        (None, None) => {}
    }

    match &r.apache.kind {
        WiringKind::Standard => {}
        WiringKind::Php7 => add(
            FindingLevel::Blocker,
            "Apache loads PHP 7 (php7_module). Updating PHP alone only handles PHP 8; use the full upgrade instead.".into(),
        ),
        WiringKind::Nonstandard { reason } => add(
            FindingLevel::Blocker,
            format!("Apache doesn't load PHP the standard XAMPP way ({reason}). This needs a manual update."),
        ),
        WiringKind::NotFound => add(
            FindingLevel::Blocker,
            "No Apache configuration loading PHP was found under apache\\conf.".into(),
        ),
    }

    if let Some(e) = &r.apache_service_error {
        add(FindingLevel::Blocker, format!("Apache service: {e}"));
    }

    let mut reported: Vec<&str> = r.website.iter().filter_map(|p| p.reported_php()).collect();
    reported.sort();
    reported.dedup();
    match (reported.len(), &r.website_php) {
        (0, _) => {
            let reachable = r.website.iter().any(|p| p.status.is_some());
            add(
                FindingLevel::Info,
                if reachable {
                    "The website didn't report its PHP version (the Server and X-Powered-By headers have no PHP/ entry). The update will ask before using a temporary check file instead.".into()
                } else {
                    "The website didn't answer, so its PHP version couldn't be read. Is Apache running?".into()
                },
            );
        }
        (1, Some(web)) => {
            if let Some(cli) = &r.cli {
                let same = match (PhpVersion::parse(web), PhpVersion::parse(&cli.version)) {
                    (Some(a), Some(b)) => a.same_release(&b),
                    _ => web == &cli.version,
                };
                if !same {
                    add(
                        FindingLevel::Blocker,
                        format!(
                            "The website runs PHP {web}, but this install's php.exe is {}. Apache may be loading a different PHP.",
                            cli.version
                        ),
                    );
                }
            }
        }
        _ => add(
            FindingLevel::Blocker,
            format!(
                "Different pages report different PHP versions ({}). More than one PHP may be serving this install.",
                reported.join(", ")
            ),
        ),
    }

    match &r.security {
        Some(SecurityStatus::EndOfLife { line, ended }) => add(
            FindingLevel::Warning,
            format!("PHP {line} stopped getting security fixes on {ended}. Change to a supported release line."),
        ),
        Some(SecurityStatus::BelowMinimum {
            minimum,
            advisory,
            recorded,
            ..
        }) => add(
            FindingLevel::Warning,
            format!(
                "PHP {} is below {minimum}, the first release fixing {} (recorded {recorded}).",
                r.cli.as_ref().map(|c| c.version.as_str()).unwrap_or("?"),
                advisory.as_deref().unwrap_or("a known security advisory")
            ),
        ),
        Some(SecurityStatus::UpToDateAsOf { recorded, .. }) => add(
            FindingLevel::Info,
            format!("No known advisory affects this PHP version, as of {recorded}. Check for newer advisories."),
        ),
        Some(SecurityStatus::UnknownLine { line }) => add(
            FindingLevel::Info,
            format!("PHP {line} isn't in this app's support table, so its security status is unknown."),
        ),
        None => {}
    }
    if let Some(eol) = r.security.as_ref().and_then(|s| s.end_of_life_soon(today)) {
        add(
            FindingLevel::Warning,
            format!(
                "PHP {} stops getting security fixes on {eol}. Plan a change to a newer release line.",
                r.cli
                    .as_ref()
                    .and_then(|c| PhpVersion::parse(&c.version))
                    .map(|v| v.line())
                    .unwrap_or_default()
            ),
        );
    }
    if let Some(pma) = &r.phpmyadmin_version {
        add(
            FindingLevel::Info,
            format!("phpMyAdmin {pma} is installed."),
        );
        if let Some(php) = r.website_php.as_deref().and_then(PhpVersion::parse) {
            if let Some(message) = super::phpmyadmin_compat::warning(pma, &php) {
                add(FindingLevel::Warning, message);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    /// Pass 31 L1: a `php` folder that is itself a junction is a blocker.
    #[cfg(windows)]
    #[test]
    fn a_php_folder_that_is_a_junction_is_a_blocker() {
        let base =
            std::env::temp_dir().join(format!("xampp-php-link-{:016x}", rand::random::<u64>()));
        let root = base.join("xampp");
        let real = base.join("moved-php");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        assert_eq!(super::php_folder_link_blocker(&root), None);
        std::fs::create_dir_all(root.join("php")).unwrap();
        assert_eq!(super::php_folder_link_blocker(&root), None);
        std::fs::remove_dir(root.join("php")).unwrap();
        let made = crate::platform::command("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("php"))
            .arg(&real)
            .output()
            .expect("mklink /J");
        assert!(made.status.success(), "junction fixture");
        let reason = super::php_folder_link_blocker(&root).expect("refused");
        assert!(reason.contains("junction or symbolic link"), "{reason}");
        std::fs::remove_dir(root.join("php")).unwrap();
        let _ = std::fs::remove_dir_all(base);
    }

    #[cfg(windows)]
    #[test]
    fn hung_php_probes_time_out_or_cancel_and_release_the_job() {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};
        let powershell =
            std::path::PathBuf::from(crate::platform::command("powershell.exe").get_program());
        // PowerShell stands in for a PHP extension stuck during startup. Its
        // trailing comment ignores the PHP flags appended by the real probe.
        let args = [
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 30 #",
        ];
        let start = Instant::now();
        let error =
            super::probe_php_with_timeout(&powershell, &args, None, Duration::from_millis(500))
                .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(10));

        let control = crate::jobs::JobControl::default();
        let flag = control.cancel_flag();
        let cancel = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            flag.store(true, Ordering::SeqCst);
        });
        let start = Instant::now();
        let error = crate::jobs::with_job(control, || {
            super::probe_php_with_timeout(&powershell, &args, None, Duration::from_secs(30))
        })
        .unwrap_err();
        cancel.join().unwrap();
        assert!(error.to_string().contains("cancelled"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(
            !crate::jobs::cancel_requested(),
            "the cancelled job was released"
        );
        assert!(crate::platform::output_with_timeout(
            crate::platform::command("cmd.exe").args(["/C", "echo next-job"]),
            Duration::from_secs(5),
        )
        .unwrap()
        .status
        .success());
    }

    use super::*;

    const XAMPP_CONF: &str = r#"
<IfModule env_module>
    SetEnv MIBDIRS "D:/xampp/php/extras/mibs"
</IfModule>
LoadFile "D:/xampp/php/php8ts.dll"
LoadFile "D:/xampp/php/libpq.dll"
LoadModule php_module "D:/xampp/php/php8apache2_4.dll"
<FilesMatch "\.php$">
    SetHandler application/x-httpd-php
</FilesMatch>
#<FilesMatch "\.php$">
#    SetHandler application/x-httpd-php-cgi
#</FilesMatch>
<IfModule php_module>
    PHPINIDir "D:/xampp/php"
</IfModule>
"#;

    fn conf(text: &str) -> Vec<(PathBuf, String)> {
        vec![(
            PathBuf::from(r"D:\xampp\apache\conf\extra\httpd-xampp.conf"),
            text.to_string(),
        )]
    }

    #[test]
    fn stock_xampp_config_is_standard() {
        let w = wiring_from_configs(Path::new(r"D:\xampp"), &conf(XAMPP_CONF));
        assert_eq!(w.kind, WiringKind::Standard);
        assert_eq!(
            w.load_files,
            vec!["D:/xampp/php/php8ts.dll", "D:/xampp/php/libpq.dll"]
        );
        assert_eq!(w.php_ini_dir.as_deref(), Some("D:/xampp/php"));
    }

    #[test]
    fn php_ini_dirs_must_all_name_this_install_without_guessing_a_current_directory() {
        let root = Path::new(r"D:\xampp");
        for path in ["D:/XAMPP/php/", r"d:\xampp\PHP\"] {
            let text = XAMPP_CONF.replace(
                "PHPINIDir \"D:/xampp/php\"",
                &format!("PHPINIDir \"{path}\""),
            );
            assert_eq!(
                wiring_from_configs(root, &conf(&text)).kind,
                WiringKind::Standard
            );
        }
        for path in [
            "C:/other/php",
            "D:/xampp-old/php",
            "php",
            "/xampp/php",
            "${PHP_DIR}",
        ] {
            let text = XAMPP_CONF.replace(
                "PHPINIDir \"D:/xampp/php\"",
                &format!("PHPINIDir \"{path}\""),
            );
            assert!(
                matches!(wiring_from_configs(root, &conf(&text)).kind, WiringKind::Nonstandard { reason } if reason.contains("PHPINIDir"))
            );
            for configs in [
                vec![
                    (PathBuf::from("first.conf"), text.clone()),
                    (
                        PathBuf::from("last.conf"),
                        XAMPP_CONF.replace("LoadModule php_module", "#LoadModule php_module"),
                    ),
                ],
                vec![
                    (PathBuf::from("first.conf"), XAMPP_CONF.into()),
                    (PathBuf::from("last.conf"), format!("PHPINIDir \"{path}\"")),
                ],
            ] {
                assert!(
                    matches!(wiring_from_configs(root, &configs).kind, WiringKind::Nonstandard { reason } if reason.contains("PHPINIDir"))
                );
            }
        }
        let missing = XAMPP_CONF.replace("PHPINIDir \"D:/xampp/php\"", "# PHPINIDir omitted");
        assert!(
            matches!(wiring_from_configs(root, &conf(&missing)).kind, WiringKind::Nonstandard { reason } if reason.contains("PHPINIDir is missing"))
        );
    }

    fn cli_fixture() -> PhpCli {
        serde_json::from_value(serde_json::json!({
            "version": "8.2.12", "thread_safe": true, "x64": true,
            "compiler": null, "ini_file": "D:/xampp/php/php.ini",
            "extension_dir": "D:/xampp/php/ext", "scanned_ini_files": null,
            "extensions": [], "zend_extensions": [], "startup_messages": []
        }))
        .unwrap()
    }

    #[test]
    fn production_metadata_refuses_foreign_ini_extensions_and_unpreserved_overrides() {
        let root = Path::new(r"D:\xampp");
        let current = cli_fixture();
        assert!(production_cli_path_problems(root, &current).is_empty());
        let mut wrong_ini = current.clone();
        wrong_ini.ini_file = Some(PathBuf::from(r"C:\other\php.ini"));
        assert!(production_cli_path_problems(root, &wrong_ini)
            .iter()
            .any(|p| p.contains("did not load")));
        wrong_ini.ini_file = None;
        assert!(!production_cli_path_problems(root, &wrong_ini).is_empty());
        for path in [
            "C:/other/ext",
            "D:/xampp-old/php/ext",
            "ext",
            "/xampp/php/ext",
            "${PHP_EXTENSIONS}",
        ] {
            let mut cli = current.clone();
            cli.extension_dir = Some(path.into());
            assert!(
                production_cli_path_problems(root, &cli)
                    .iter()
                    .any(|p| p.contains("extension_dir")),
                "{path}"
            );
        }
        let mut missing = current.clone();
        missing.extension_dir = None;
        assert!(!production_cli_path_problems(root, &missing).is_empty());
        let mut scanned = current.clone();
        scanned.scanned_ini_files = Some("D:/config/override.ini\n".into());
        assert!(production_cli_path_problems(root, &scanned)
            .iter()
            .any(|p| p.contains("additional scanned INI")));
        assert_eq!(
            production_cli_path_problems(Path::new(r"D:\xampp82"), &current).len(),
            2
        );
    }

    #[test]
    fn loaded_xdebug_is_noted_without_blocking_the_update() {
        let report = |cli: PhpCli| PhpCheckReport {
            created_at: Utc::now(),
            xampp_root: PathBuf::from(r"D:\xampp"),
            php_dir: PathBuf::from(r"D:\xampp\php"),
            cli: Some(cli),
            cli_error: None,
            apache: ApacheWiring {
                kind: WiringKind::Standard,
                config_file: None,
                module_name: None,
                module_path: None,
                load_files: Vec::new(),
                php_ini_dir: None,
            },
            apache_service: Some("Apache2.4".into()),
            apache_service_error: None,
            website: Vec::new(),
            website_php: None,
            security: None,
            phpmyadmin_version: None,
            findings: Vec::new(),
            update_supported: false,
        };
        let today = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
        let note = |f: &[PhpFinding]| {
            f.iter()
                .find(|f| f.message.contains("Xdebug is loaded"))
                .map(|f| matches!(f.level, FindingLevel::Info))
        };
        let mut with = cli_fixture();
        with.zend_extensions = vec!["Xdebug".into()];
        assert_eq!(note(&findings(&report(with), today)), Some(true));
        assert_eq!(note(&findings(&report(cli_fixture()), today)), None);
    }

    #[test]
    fn probe_metadata_accepts_false_for_absent_scanned_ini_files() {
        let probe: CliProbe = serde_json::from_value(serde_json::json!({
            "version": "8.2.12", "zts": true, "int_size": 8,
            "ini": "D:/xampp/php/php.ini", "extension_dir": "D:/xampp/php/ext",
            "scanned_ini_files": false, "extensions": [], "zend_extensions": []
        }))
        .unwrap();
        assert_eq!(probe.scanned_ini_files, None);
        assert_eq!(probe.extension_dir.as_deref(), Some("D:/xampp/php/ext"));
    }

    #[test]
    fn apache_specific_ini_cannot_bypass_the_verified_cli_configuration() {
        let root = wiring_fixture();
        std::fs::create_dir_all(root.join("php")).unwrap();
        let path = root.join("php/php-apache2handler.ini");
        std::fs::write(&path, "extension_dir=C:/other/ext").unwrap();
        assert!(
            matches!(read_apache_wiring(&root).kind, WiringKind::Nonstandard { reason } if reason.contains("overrides php.ini"))
        );
        assert!(require_production_paths(&root)
            .unwrap_err()
            .to_string()
            .contains("nothing was stopped"));
        assert!(
            !root.join("php/php.exe").exists(),
            "refusal must precede the CLI probe"
        );
        assert_eq!(std::fs::read(path).unwrap(), b"extension_dir=C:/other/ext");
        std::fs::remove_dir_all(root).unwrap();
    }

    fn wiring_fixture() -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("xampp-php-wiring-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
        let config = XAMPP_CONF.replace("D:/xampp", &root.to_string_lossy().replace('\\', "/"));
        std::fs::write(root.join("apache/conf/httpd.conf"), config).unwrap();
        root
    }

    #[test]
    fn undecodable_apache_configs_cannot_hide_an_additional_php_handler() {
        let root = wiring_fixture();
        assert_eq!(read_apache_wiring(&root).kind, WiringKind::Standard);
        let path = root.join("apache/conf/extra/other.CONF");
        let bytes = b"# ANSI comment: \xe9\nSetHandler application/x-httpd-php-cgi\n";
        std::fs::write(&path, bytes).unwrap();
        let wiring = read_apache_wiring(&root);
        assert!(
            matches!(&wiring.kind, WiringKind::Nonstandard { reason } if reason.contains("could not be fully read") && reason.contains("other.CONF"))
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_file(path).unwrap();
        assert_eq!(read_apache_wiring(&root).kind, WiringKind::Standard);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_apache_config_is_a_blocker_instead_of_being_skipped() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = wiring_fixture();
        let path = root.join("apache/conf/extra/second.conf");
        std::fs::write(&path, "LoadModule php_module another-php.dll").unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(
            matches!(read_apache_wiring(&root).kind, WiringKind::Nonstandard { reason } if reason.contains("could not be fully read") && reason.contains("second.conf"))
        );
        drop(locked);
        assert!(
            matches!(read_apache_wiring(&root).kind, WiringKind::Nonstandard { reason } if reason.contains("2 PHP modules"))
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn module_from_another_folder_or_install_is_nonstandard() {
        let text = XAMPP_CONF.replace(
            "D:/xampp/php/php8apache2_4.dll",
            "C:/php84/php8apache2_4.dll",
        );
        let w = wiring_from_configs(Path::new(r"D:\xampp"), &conf(&text));
        assert!(
            matches!(w.kind, WiringKind::Nonstandard { .. }),
            "{:?}",
            w.kind
        );
    }

    #[test]
    fn drive_relative_module_path_matches() {
        let text = XAMPP_CONF.replace(
            "D:/xampp/php/php8apache2_4.dll",
            "/xampp/php/php8apache2_4.dll",
        );
        let w = wiring_from_configs(Path::new(r"D:\xampp"), &conf(&text));
        assert_eq!(w.kind, WiringKind::Standard);
    }

    #[test]
    fn php7_cgi_and_double_modules_are_recognised() {
        let root = Path::new(r"D:\xampp");
        let php7 = XAMPP_CONF.replace("LoadModule php_module", "LoadModule php7_module");
        assert_eq!(
            wiring_from_configs(root, &conf(&php7)).kind,
            WiringKind::Php7
        );

        let cgi = XAMPP_CONF.replace(
            "#    SetHandler application/x-httpd-php-cgi",
            "    SetHandler application/x-httpd-php-cgi",
        );
        assert!(matches!(
            wiring_from_configs(root, &conf(&cgi)).kind,
            WiringKind::Nonstandard { .. }
        ));

        let mut two = conf(XAMPP_CONF);
        two.push((
            PathBuf::from(r"D:\xampp\apache\conf\extra\other.conf"),
            r#"LoadModule php_module "C:/php/php8apache2_4.dll""#.into(),
        ));
        assert!(matches!(
            wiring_from_configs(root, &two).kind,
            WiringKind::Nonstandard { .. }
        ));

        assert_eq!(
            wiring_from_configs(root, &conf("# nothing")).kind,
            WiringKind::NotFound
        );
    }

    #[test]
    fn reads_php_version_from_server_and_powered_by_headers() {
        assert_eq!(
            php_version_in_header("Apache/2.4.58 (Win64) OpenSSL/3.1.3 PHP/8.2.12").as_deref(),
            Some("8.2.12")
        );
        assert_eq!(
            php_version_in_header("PHP/8.4.27-1").as_deref(),
            Some("8.4.27-1")
        );
        assert_eq!(php_version_in_header("Apache/2.4.58 (Win64)"), None);
    }

    #[test]
    fn parses_the_php_v_build_line() {
        let b = parse_build_line(
            "PHP 8.2.12 (cli) (built: Oct 24 2023 21:15:15) (ZTS Visual C++ 2019 x64)\nCopyright",
        )
        .unwrap();
        assert_eq!(b.compiler.as_deref(), Some("Visual C++ 2019"));
        assert!(b.x64);
        let b = parse_build_line("PHP 8.4.27 (cli) (NTS Visual C++ 2022 x86)").unwrap();
        assert!(!b.x64);
    }

    fn probe(server: Option<&str>, powered: Option<&str>) -> WebsiteProbe {
        WebsiteProbe {
            url: "http://127.0.0.1/".into(),
            host_header: None,
            status: Some(200),
            server_php: server.map(str::to_string),
            powered_by_php: powered.map(str::to_string),
            error: None,
        }
    }

    #[test]
    fn website_php_needs_every_probe_to_agree() {
        assert_eq!(
            agreed_website_php(&[
                probe(Some("8.2.12"), Some("8.2.12")),
                probe(None, Some("8.2.12"))
            ])
            .as_deref(),
            Some("8.2.12")
        );
        assert_eq!(
            agreed_website_php(&[probe(Some("8.2.12"), None), probe(Some("8.4.27"), None)]),
            None
        );
        assert_eq!(agreed_website_php(&[probe(None, None)]), None);
    }

    #[test]
    fn config_paths_compare_like_windows() {
        let root = Path::new(r"D:\xampp");
        assert!(config_path_is(
            "D:/xampp/php/php8apache2_4.dll",
            root,
            &["php", "php8apache2_4.dll"]
        ));
        assert!(config_path_is(
            r"d:\XAMPP\php\PHP8APACHE2_4.DLL",
            root,
            &["php", "php8apache2_4.dll"]
        ));
        assert!(config_path_is(
            "/xampp/php/php8apache2_4.dll",
            root,
            &["php", "php8apache2_4.dll"]
        ));
        assert!(!config_path_is(
            "C:/xampp/php/php8apache2_4.dll",
            root,
            &["php", "php8apache2_4.dll"]
        ));
    }
}
