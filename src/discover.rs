use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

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
    let (databases, database_discovery_error) = match list_databases(&root) {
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
    let output = Command::new(exe).arg("-v").output();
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

pub fn list_services_via_sc() -> std::io::Result<Vec<ServiceInfo>> {
    let output = Command::new("sc.exe").args(["query", "state=", "all"]).output()?;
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
            let config = Command::new("sc.exe")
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
    let mysql = root.join("mysql").join("bin").join("mysql.exe");
    if !mysql.is_file() {
        return Ok(Vec::new());
    }

    let password = std::env::var("XAMPP_MIGRATE_DB_PASSWORD").ok();
    let mut cmd = Command::new(&mysql);
    cmd.args([
        "-N",
        "-B",
        "-e",
        "SHOW DATABASES;",
        "-uroot",
        "-h127.0.0.1",
    ]);
    if let Some(pw) = password {
        cmd.env("MYSQL_PWD", pw);
    }

    let output = cmd.output().map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(MigrateError::Other(format!("SHOW DATABASES failed: {stderr}")));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let system = [
        "information_schema",
        "mysql",
        "performance_schema",
        "phpmyadmin",
        "test",
    ];
    let dbs = stdout
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|s| !system.contains(&s.to_lowercase().as_str()))
        .map(String::from)
        .collect();
    Ok(dbs)
}

pub fn scan_wordpress_sites(htdocs: &Path) -> Vec<PathBuf> {
    if !htdocs.is_dir() {
        return Vec::new();
    }
    let mut sites = Vec::new();
    for entry in std::fs::read_dir(htdocs).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() && path.join("wp-config.php").is_file() {
            sites.push(path);
        }
    }
    sites.sort();
    sites
}
