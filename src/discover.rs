use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XamppInstall {
    pub root: PathBuf,
    pub apache: Option<ComponentInfo>,
    pub mysql: Option<ComponentInfo>,
    pub php: Option<ComponentInfo>,
    pub htdocs: PathBuf,
    pub services: Vec<ServiceInfo>,
    pub detected_databases: Vec<String>,
    /// Set when database discovery (SHOW DATABASES) was attempted but failed
    /// (unreachable/unauthenticated server) — distinguishes that from an
    /// install that genuinely has zero user databases.
    #[serde(default)]
    pub database_discovery_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentInfo {
    pub path: PathBuf,
    pub version_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceInfo {
    pub name: String,
    pub state: String,
    pub image_path: String,
}

pub const COMMON_ROOTS: &[&str] = &[
    r"C:\xampp",
    r"D:\xampp",
    r"E:\xampp",
    r"C:\Program Files\xampp",
    r"C:\Program Files (x86)\xampp",
];

pub fn discover(xampp_root: Option<&Path>) -> Result<XamppInstall> {
    let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
    discover_with_password(xampp_root, password.as_deref())
}

/// `discover` with an explicit root password for the database listing,
/// for callers holding one in memory (the GUI) rather than in the env.
pub fn discover_with_password(xampp_root: Option<&Path>, db_password: Option<&str>) -> Result<XamppInstall> {
    let root = match xampp_root {
        Some(p) => {
            if !is_probable_xampp(p) {
                return Err(MigrateError::InstallNotFound(p.display().to_string()));
            }
            p.to_path_buf()
        }
        None => auto_detect_root()?,
    };

    let apache = component_version(&root.join("apache").join("bin").join("httpd.exe"));
    let mysql = component_version(
        &root
            .join("mysql")
            .join("bin")
            .join("mysqld.exe"),
    );
    let php = component_version(&root.join("php").join("php.exe"));

    let services = list_xampp_services(&root);
    let (databases, database_discovery_error) = match list_databases_with_password(&root, db_password) {
        Ok(dbs) => (dbs, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };

    let htdocs = root.join("htdocs");
    Ok(XamppInstall {
        root,
        apache,
        mysql,
        php,
        htdocs,
        services,
        detected_databases: databases,
        database_discovery_error,
    })
}

pub fn auto_detect_root() -> Result<PathBuf> {
    for candidate in COMMON_ROOTS {
        let p = PathBuf::from(candidate);
        if is_probable_xampp(&p) {
            return Ok(p);
        }
    }

    if let Ok(services) = list_services_via_sc() {
        for svc in services {
            if let Some(root) = xampp_root_from_image_path(&svc.image_path) {
                if is_probable_xampp(&root) {
                    return Ok(root);
                }
            }
        }
    }

    Err(MigrateError::InstallNotFound(
        "no XAMPP root found (use --xampp-root)".into(),
    ))
}

pub fn is_probable_xampp(root: &Path) -> bool {
    root.is_dir()
        && root.join("apache").is_dir()
        && root.join("mysql").is_dir()
        && root.join("php").is_dir()
        && root.join("htdocs").is_dir()
}

fn component_version(exe: &Path) -> Option<ComponentInfo> {
    if !exe.is_file() {
        return None;
    }
    let hint = run_version_cmd(exe);
    Some(ComponentInfo {
        path: exe.to_path_buf(),
        version_hint: hint,
    })
}

fn run_version_cmd(exe: &Path) -> String {
    let flag = if exe.file_stem().is_some_and(|s| s.to_string_lossy().to_ascii_lowercase().starts_with("mysql")) { "--version" } else { "-v" };
    let output = crate::platform::command(exe).arg(flag).output();
    match output {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let combined = if stdout.trim().is_empty() {
                stderr
            } else {
                stdout
            };
            combined
                .lines()
                .take(3)
                .collect::<Vec<_>>()
                .join(" | ")
                .trim()
                .to_string()
        }
        Err(e) => format!("version check failed: {e}"),
    }
}

fn list_xampp_services(root: &Path) -> Vec<ServiceInfo> {
    let needle = root.to_string_lossy().to_lowercase();
    list_services_via_sc()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.image_path.to_lowercase().contains(&needle))
        .collect()
}

/// One PowerShell/CIM call instead of `sc query` plus one `sc qc`
/// subprocess per service — hundreds of subprocess spawns on a busy
/// machine (called from discover, gates, and rehearse paths; see audit).
/// Falls back to the slower per-service `sc.exe` path if PowerShell is
/// unavailable or returns something unparseable, so service discovery
/// never silently returns nothing just because the fast path failed.
pub fn list_services_via_sc() -> std::io::Result<Vec<ServiceInfo>> {
    match list_services_via_cim() {
        Ok(services) => Ok(services),
        Err(_) => list_services_via_sc_slow(),
    }
}

fn list_services_via_cim() -> std::io::Result<Vec<ServiceInfo>> {
    let output = crate::platform::command("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-CimInstance Win32_Service | Select-Object Name,State,PathName | ConvertTo-Json -Compress",
        ])
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other("powershell Get-CimInstance Win32_Service failed"));
    }
    parse_cim_services_json(&String::from_utf8_lossy(&output.stdout))
}

#[derive(Deserialize)]
struct CimService {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "State")]
    state: Option<String>,
    #[serde(rename = "PathName")]
    path_name: Option<String>,
}

/// `ConvertTo-Json` collapses a single-element pipeline result to a bare
/// object instead of a one-element array — a well-known PowerShell gotcha —
/// so both shapes have to be accepted here.
fn parse_cim_services_json(text: &str) -> std::io::Result<Vec<ServiceInfo>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(std::io::Error::other("empty CIM service list output"));
    }
    let raw: serde_json::Value =
        serde_json::from_str(trimmed).map_err(std::io::Error::other)?;
    let items: Vec<CimService> = match raw {
        serde_json::Value::Array(_) => {
            serde_json::from_value(raw).map_err(std::io::Error::other)?
        }
        other => vec![serde_json::from_value(other).map_err(std::io::Error::other)?],
    };
    Ok(items
        .into_iter()
        .map(|c| ServiceInfo {
            name: c.name.unwrap_or_default(),
            state: c.state.unwrap_or_default(),
            image_path: c.path_name.unwrap_or_default(),
        })
        .collect())
}

/// Original `sc query state= all` + one `sc qc <name>` per service.
/// Deliberately kept as a fallback for `list_services_via_sc` rather than
/// removed — see its doc comment.
fn list_services_via_sc_slow() -> std::io::Result<Vec<ServiceInfo>> {
    let output = crate::platform::command("sc.exe").args(["query", "state=", "all"]).output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    parse_sc_query_output(&text)
}

fn parse_sc_query_output(text: &str) -> std::io::Result<Vec<ServiceInfo>> {
    let mut services = Vec::new();
    let mut current_name = String::new();
    let mut current_state = String::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("SERVICE_NAME:") {
            current_name = rest.trim().to_string();
        } else if let Some(rest) = trimmed.strip_prefix("STATE") {
            current_state = rest.trim().to_string();
        } else if trimmed.starts_with("WIN32_EXIT_CODE") && !current_name.is_empty() {
            let config = crate::platform::command("sc.exe")
                .args(["qc", &current_name])
                .output()?;
            let cfg_text = String::from_utf8_lossy(&config.stdout);
            let image = extract_binary_path(&cfg_text).unwrap_or_default();
            services.push(ServiceInfo {
                name: current_name.clone(),
                state: current_state.clone(),
                image_path: image,
            });
            current_name.clear();
            current_state.clear();
        }
    }
    Ok(services)
}

fn extract_binary_path(sc_qc_output: &str) -> Option<String> {
    for line in sc_qc_output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("BINARY_PATH_NAME") {
            return Some(rest.trim().trim_start_matches(':').trim().to_string());
        }
    }
    None
}

fn xampp_root_from_image_path(image_path: &str) -> Option<PathBuf> {
    let lower = image_path.to_lowercase();
    if !lower.contains("xampp") {
        return None;
    }
    let re = Regex::new(r"(?i)([a-z]:\\[^\\]+\\xampp)").ok()?;
    re.find(image_path)
        .map(|m| PathBuf::from(m.as_str()))
}

/// Lists user databases via local mysql client. Requires reachable server and credentials.
pub fn list_databases(root: &Path) -> Result<Vec<String>> {
    let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
    list_databases_with_password(root, password.as_deref())
}

/// `list_databases` with an explicit root password (None = no password).
pub fn list_databases_with_password(root: &Path, password: Option<&str>) -> Result<Vec<String>> {
    let mysql = root.join("mysql").join("bin").join("mysql.exe");
    if !mysql.is_file() {
        return Ok(Vec::new());
    }

    let mut cmd = crate::platform::command(&mysql);
    let _client_defaults =
        crate::production_endpoints::configure_client(&mut cmd, root, password)?;
    cmd.args([
        "-N",
        "-B",
        "-e",
        "SHOW DATABASES;",
    ]);

    let output = cmd.output().map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        crate::production_endpoints::maybe_log_mysql_client_failure(&cmd, &stdout, &stderr);
        let invocation =
            crate::production_endpoints::mysql_client_invocation_redacted(&cmd);
        return Err(MigrateError::Other(format!(
            "SHOW DATABASES failed: {stderr} (command: {invocation}; set XAMPP_TOOLBOX_MYSQL_DEBUG=1 and retry to append details to %TEMP%\\xampp-toolbox-mysql-client.log)"
        )));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let dbs = stdout
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_system_database(s))
        .map(String::from)
        .collect();
    Ok(dbs)
}

fn is_system_database(name: &str) -> bool {
    let system = [
        "information_schema",
        "mysql",
        "performance_schema",
        "phpmyadmin",
        "test",
        "sys",
    ];
    system.contains(&name.to_ascii_lowercase().as_str())
}

const WP_SCAN_SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "vendor",
    "dist",
    "build",
    ".next",
    ".cache",
];

/// Recursive, cycle-safe walk collecting every `wp-config.php` path under
/// `htdocs` — shared by `scan_wordpress_sites` below (site folders, for
/// audit/plan's lightweight count) and `wordpress::scan_wordpress_sites`
/// (full per-site inspection, for `wordpress scan`/rollout), so the two no
/// longer disagree about which installs exist just because one walked only
/// htdocs's immediate children (see docs/AUDIT.md finding D). A directory
/// symlink/junction loop can't make this run forever: `visited` tracks
/// canonicalized directories already queued.
pub fn find_wp_config_paths(htdocs: &Path) -> (Vec<PathBuf>, Vec<String>) {
    if !htdocs.is_dir() {
        return (Vec::new(), Vec::new());
    }
    let mut pending = vec![htdocs.to_path_buf()];
    let mut visited: std::collections::HashSet<PathBuf> =
        std::fs::canonicalize(htdocs).into_iter().collect();
    let mut configs = Vec::new();
    let mut scan_errors = Vec::new();

    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) => {
                scan_errors.push(format!("{}: {}", dir.display(), e));
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if WP_SCAN_SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                if let Ok(canon) = std::fs::canonicalize(&path) {
                    if !visited.insert(canon) {
                        continue;
                    }
                }
                pending.push(path);
            } else if entry.file_name() == "wp-config.php" {
                configs.push(path);
            }
        }
    }
    configs.sort();
    (configs, scan_errors)
}

/// Site folders (the directory directly containing `wp-config.php`) found
/// anywhere under `htdocs`, recursively. Used by `audit`/`plan` for a
/// lightweight site count — for the full per-site database/readiness
/// inspection used by the `wordpress scan` command and rollout, see
/// `wordpress::scan_wordpress_sites`.
pub fn scan_wordpress_sites(htdocs: &Path) -> Vec<PathBuf> {
    let (configs, _scan_errors) = find_wp_config_paths(htdocs);
    let mut sites: Vec<PathBuf> = configs
        .into_iter()
        .filter_map(|config| config.parent().map(|p| p.to_path_buf()))
        .collect();
    sites.sort();
    sites.dedup();
    sites
}

/// Path from `htdocs` to the WordPress root (directory containing `wp-config.php`)
/// for the install whose top-level folder name is `top_folder` (e.g. `a11ymelb/public`
/// when `wp-config.php` lives under `htdocs/a11ymelb/public/`). When several installs
/// share the same top folder, picks the shallowest `wp-config.php`, matching catalog sync.
pub fn wp_site_root_relative(htdocs: &Path, top_folder: &str) -> Option<PathBuf> {
    if !htdocs.is_dir() {
        return None;
    }
    let (configs, _) = find_wp_config_paths(htdocs);
    let mut best: Option<(usize, PathBuf)> = None;
    for config in configs {
        let relative = config.strip_prefix(htdocs).ok()?;
        let rel_str = relative.to_string_lossy().replace('\\', "/");
        let top = rel_str.split('/').next().unwrap_or("");
        if top != top_folder {
            continue;
        }
        let depth = rel_str.split('/').count();
        let root = relative.parent()?;
        if best.as_ref().map(|(d, _)| depth < *d).unwrap_or(true) {
            best = Some((depth, root.to_path_buf()));
        }
    }
    best.map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_database_filter_excludes_sys_case_insensitively() {
        for name in ["sys", "SYS", "mysql", "information_schema", "performance_schema", "phpmyadmin", "test"] {
            assert!(is_system_database(name));
        }
        for name in ["wordpress", "system", "my_sys"] { assert!(!is_system_database(name)); }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-toolbox-test-wpscan-{tag}-{nanos}"))
    }

    #[test]
    fn scan_wordpress_sites_finds_nested_installs_not_just_immediate_children() {
        // Regression test for docs/AUDIT.md finding D: this used to only
        // check htdocs's immediate children, so a site nested a level
        // deeper (a common layout: htdocs/clients/acme/wp-config.php)
        // would never show up in audit/plan's count, even though the
        // recursive `wordpress scan` command found it fine.
        let htdocs = temp_dir("nested").join("htdocs");
        std::fs::create_dir_all(htdocs.join("top-level-site")).unwrap();
        std::fs::write(htdocs.join("top-level-site").join("wp-config.php"), "").unwrap();
        std::fs::create_dir_all(htdocs.join("clients").join("acme")).unwrap();
        std::fs::write(
            htdocs.join("clients").join("acme").join("wp-config.php"),
            "",
        )
        .unwrap();

        let sites = scan_wordpress_sites(&htdocs);
        assert_eq!(sites.len(), 2, "{sites:?}");
        assert!(sites.iter().any(|p| p.ends_with("top-level-site")));
        assert!(sites.iter().any(|p| p.ends_with("acme")));

        let _ = std::fs::remove_dir_all(htdocs.parent().unwrap());
    }

    #[test]
    fn scan_wordpress_sites_empty_for_missing_htdocs() {
        let htdocs = temp_dir("missing").join("htdocs");
        assert!(scan_wordpress_sites(&htdocs).is_empty());
    }

    #[test]
    fn wp_site_root_relative_finds_nested_wp_config() {
        let htdocs = temp_dir("wp-root-rel").join("htdocs");
        std::fs::create_dir_all(htdocs.join("a11ymelb/public")).unwrap();
        std::fs::write(htdocs.join("a11ymelb/public/wp-config.php"), "").unwrap();

        assert_eq!(
            wp_site_root_relative(&htdocs, "a11ymelb").unwrap(),
            PathBuf::from("a11ymelb/public")
        );
        assert!(wp_site_root_relative(&htdocs, "missing").is_none());

        let _ = std::fs::remove_dir_all(htdocs.parent().unwrap());
    }

    #[test]
    fn parses_array_shaped_cim_output() {
        let json = r#"[{"Name":"Apache2.4","State":"Running","PathName":"\"C:\\xampp\\apache\\bin\\httpd.exe\" -k runservice"},{"Name":"mysql","State":"Stopped","PathName":"\"C:\\xampp\\mysql\\bin\\mysqld.exe\" --defaults-file=x"}]"#;
        let services = parse_cim_services_json(json).unwrap();
        assert_eq!(services.len(), 2);
        assert_eq!(services[0].name, "Apache2.4");
        assert_eq!(services[0].state, "Running");
        assert!(services[1].image_path.contains("mysqld.exe"));
    }

    #[test]
    fn parses_single_object_cim_output_as_one_element() {
        // ConvertTo-Json collapses a single pipeline result to a bare
        // object instead of a one-element array.
        let json = r#"{"Name":"Spooler","State":"Running","PathName":"C:\\Windows\\System32\\spoolsv.exe"}"#;
        let services = parse_cim_services_json(json).unwrap();
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].name, "Spooler");
    }

    #[test]
    fn empty_output_is_an_error_not_an_empty_list() {
        // Distinguishes "PowerShell produced nothing" (fall back to the
        // slow path) from "there are genuinely zero services" (never
        // actually happens on Windows, but this keeps the two cases from
        // being silently conflated).
        assert!(parse_cim_services_json("").is_err());
        assert!(parse_cim_services_json("   ").is_err());
    }

    #[test]
    fn garbage_output_is_an_error() {
        assert!(parse_cim_services_json("not json").is_err());
    }

    #[test]
    fn missing_fields_default_to_empty_strings_rather_than_failing() {
        let json = r#"[{"Name":"Weird","State":null}]"#;
        let services = parse_cim_services_json(json).unwrap();
        assert_eq!(services[0].name, "Weird");
        assert_eq!(services[0].state, "");
        assert_eq!(services[0].image_path, "");
    }
}
