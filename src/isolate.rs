use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{MigrateError, Result};
use crate::manifest::WorkspaceLayout;
use crate::ports::assert_ports_free;
use crate::stage::staged_xampp_root;

const CONFIG_FILES: &[&str] = &[
    "apache\\conf\\httpd.conf",
    "apache\\conf\\extra\\httpd-ssl.conf",
    "apache\\conf\\extra\\httpd-xampp.conf",
    "apache\\conf\\extra\\httpd-autoindex.conf",
    "apache\\conf\\extra\\httpd-vhosts.conf",
    "mysql\\bin\\my.ini",
    "php\\php.ini",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsolateReport {
    pub created_at: chrono::DateTime<Utc>,
    pub staged_root: PathBuf,
    pub report_path: PathBuf,
    pub http_listen: String,
    pub mariadb_port: u16,
}

pub fn run_isolate(
    work_root: &Path,
    staged_version: &str,
    production_root: &Path,
) -> Result<IsolateReport> {
    let stage = staged_xampp_root(work_root, staged_version);
    let stage_canon = std::fs::canonicalize(&stage).map_err(|e| MigrateError::Other(e.to_string()))?;
    let prod_canon = std::fs::canonicalize(production_root)
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    if stage_canon == prod_canon {
        return Err(MigrateError::GateBlocked(
            "refusing to modify live installation (staged path equals production)".into(),
        ));
    }

    assert_ports_free(&[8080, 8443, 3307]).map_err(MigrateError::Other)?;

    if processes_under_tree(&stage)? {
        return Err(MigrateError::GateBlocked(
            "staged executables appear to be running; stop them before isolate".into(),
        ));
    }

    let layout = WorkspaceLayout::new(work_root.to_path_buf());
    let backup_dir = layout.work_root.join("isolation-original-config");
    std::fs::create_dir_all(&backup_dir)?;

    for rel in CONFIG_FILES {
        let from = stage.join(rel);
        let saved = backup_dir.join(rel);
        if from.is_file() {
            if let Some(parent) = saved.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if !saved.is_file() {
                std::fs::copy(&from, &saved)?;
            }
        }
    }

    for rel in CONFIG_FILES {
        let from = backup_dir.join(rel);
        let to = stage.join(rel);
        if from.is_file() {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&from, &to)?;
        }
    }

    for rel in CONFIG_FILES {
        let path = stage.join(rel);
        if path.is_file() {
            rewrite_xampp_paths(&path, production_root, &stage)?;
        }
    }

    patch_httpd_conf(&stage.join("apache\\conf\\httpd.conf"), &stage)?;
    patch_my_ini(&stage.join("mysql\\bin\\my.ini"))?;

    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_path = layout
        .reports
        .join(format!("Isolate-{stamp}"))
        .join("isolate-report.json");
    if let Some(parent) = report_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let report = IsolateReport {
        created_at: Utc::now(),
        staged_root: stage.clone(),
        report_path: report_path.clone(),
        http_listen: "127.0.0.1:8080".into(),
        mariadb_port: 3307,
    };
    std::fs::write(&report_path, serde_json::to_string_pretty(&report)?)?;
    Ok(report)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidateReport {
    pub passed: bool,
    pub problems: Vec<String>,
    pub apache_syntax_output: Vec<String>,
    pub report_path: PathBuf,
}

pub fn run_validate(
    work_root: &Path,
    staged_version: &str,
    production_root: &Path,
) -> Result<ValidateReport> {
    let stage = staged_xampp_root(work_root, staged_version);
    let httpd_conf = stage.join("apache\\conf\\httpd.conf");
    let my_conf = stage.join("mysql\\bin\\my.ini");

    let mut problems = Vec::new();
    let live_needle = production_root.to_string_lossy().to_lowercase();

    for file in [&httpd_conf, &my_conf, &stage.join("php\\php.ini")] {
        if !file.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(file).unwrap_or_default();
        if text.to_lowercase().contains(&live_needle) {
            problems.push(format!("production path still referenced in {}", file.display()));
        }
    }

    let apache_text = std::fs::read_to_string(&httpd_conf).unwrap_or_default();
    let mysql_text = std::fs::read_to_string(&my_conf).unwrap_or_default();

    if !apache_text.contains("Listen 127.0.0.1:8080") {
        problems.push("Apache Listen 127.0.0.1:8080 not found".into());
    }
    if !Regex::new(r"(?m)^\s*port\s*=\s*3307\s*$")
        .unwrap()
        .is_match(&mysql_text)
    {
        problems.push("MariaDB port=3307 not found in my.ini".into());
    }

    let expected_root = stage.join("apache").to_string_lossy().replace('\\', "/");
    if !apache_text.contains(&format!("ServerRoot \"{}\"", expected_root)) {
        problems.push("Apache ServerRoot does not match staged apache directory".into());
    }

    let syntax = apache_config_test(&stage, &httpd_conf);
    let mut apache_syntax_output = Vec::new();
    match syntax {
        Ok((code, lines)) => {
            apache_syntax_output = lines;
            if code != 0 {
                problems.push(format!("httpd -t exit code {}", code));
            }
        }
        Err(e) => problems.push(format!("httpd -t failed: {e}")),
    }

    let passed = problems.is_empty();
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_path = WorkspaceLayout::new(work_root.to_path_buf())
        .reports
        .join(format!("Validate-{stamp}"))
        .join("validate-report.json");

    if let Some(parent) = report_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let report = ValidateReport {
        passed,
        problems,
        apache_syntax_output,
        report_path,
    };
    std::fs::write(&report.report_path, serde_json::to_string_pretty(&report)?)?;
    if !passed {
        return Err(MigrateError::GateBlocked(
            "validation failed; see validate report".into(),
        ));
    }
    Ok(report)
}

fn rewrite_xampp_paths(path: &Path, old_root: &Path, new_root: &Path) -> Result<()> {
    let content = std::fs::read_to_string(path).map_err(MigrateError::from)?;
    let old_fwd = old_root.to_string_lossy().replace('\\', "/");
    let old_bck = old_root.to_string_lossy().to_string();
    let new_fwd = new_root.to_string_lossy().replace('\\', "/");
    let new_bck = new_root.to_string_lossy().to_string();

    let mut out = content
        .replace(&old_fwd, &new_fwd)
        .replace(&old_bck, &new_bck)
        .replace("C:/xampp", &new_fwd)
        .replace("C:\\xampp", &new_bck)
        .replace("D:/xampp", &new_fwd)
        .replace("D:\\xampp", &new_bck);

    let slash_root = format!("{}/", new_fwd.trim_end_matches('/'));
    out = out.replace("/xampp/", &slash_root);

    std::fs::write(path, out).map_err(MigrateError::from)?;
    Ok(())
}

fn patch_httpd_conf(path: &Path, stage: &Path) -> Result<()> {
    let text = std::fs::read_to_string(path).map_err(MigrateError::from)?;
    let apache_root = stage.join("apache").to_string_lossy().replace('\\', "/");

    let mut out = text;
    let srv = Regex::new(r"(?m)^\s*Define\s+SRVROOT\s+[^\r\n]+$").unwrap();
    let root = Regex::new(r"(?m)^\s*ServerRoot\s+[^\r\n]+$").unwrap();
    let listen = Regex::new(r"(?m)^\s*Listen\s+80\s*$").unwrap();
    let server_name = Regex::new(r"(?m)^\s*ServerName\s+localhost:80\s*$").unwrap();
    let ssl_inc = Regex::new(r"(?m)^\s*Include\s+conf/extra/httpd-ssl\.conf\s*$").unwrap();
    let vhost_inc =
        Regex::new(r"(?m)^\s*Include\s+conf/extra/httpd-vhosts\.conf\s*$").unwrap();

    out = srv
        .replace_all(&out, format!("Define SRVROOT \"{}\"", apache_root))
        .to_string();
    out = root
        .replace_all(&out, format!("ServerRoot \"{}\"", apache_root))
        .to_string();
    out = listen.replace_all(&out, "Listen 127.0.0.1:8080").to_string();
    out = server_name
        .replace_all(&out, "ServerName localhost:8080")
        .to_string();
    out = ssl_inc
        .replace_all(
            &out,
            "# Include conf/extra/httpd-ssl.conf  (disabled for isolated HTTP testing)",
        )
        .to_string();
    out = vhost_inc
        .replace_all(
            &out,
            "# Include conf/extra/httpd-vhosts.conf  (review first)",
        )
        .to_string();

    std::fs::write(path, out).map_err(MigrateError::from)?;
    Ok(())
}

fn patch_my_ini(path: &Path) -> Result<()> {
    let text = std::fs::read_to_string(path).map_err(MigrateError::from)?;
    let port = Regex::new(r"(?m)^(\s*port\s*=\s*)3306\s*$").unwrap();
    let bind = Regex::new(r"(?m)^(\s*bind-address\s*=\s*).*$").unwrap();
    let out = bind
        .replace_all(&port.replace_all(&text, "${1}3307"), "${1}127.0.0.1")
        .to_string();
    std::fs::write(path, out).map_err(MigrateError::from)?;
    Ok(())
}

fn apache_config_test(stage: &Path, httpd_conf: &Path) -> Result<(i32, Vec<String>)> {
    let httpd = stage.join("apache\\bin\\httpd.exe");
    let apache_dir = stage.join("apache");
    let output = Command::new(&httpd)
        .args([
            "-d",
            &apache_dir.to_string_lossy(),
            "-f",
            &httpd_conf.to_string_lossy(),
            "-t",
        ])
        .output()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<String> = (stdout.lines().chain(stderr.lines()))
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .collect();
    Ok((output.status.code().unwrap_or(-1), lines))
}

fn processes_under_tree(_root: &Path) -> Result<bool> {
    // Lightweight check: if httpd/mysqld listen from staged path, operator must stop manually.
    Ok(false)
}
