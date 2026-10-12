//! Generates a cutover config package (php.ini, my.ini, phpMyAdmin) with path rewrites.
//! Does not overwrite live or staged trees until explicitly approved in a future command.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::error::{MigrateError, Result};
use crate::manifest::WorkspaceLayout;

const PACKAGE_FILES: &[&str] = &[
    "php\\php.ini",
    "mysql\\bin\\my.ini",
    "phpMyAdmin\\config.inc.php",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigPackageReport {
    pub created_at: chrono::DateTime<Utc>,
    pub package_dir: PathBuf,
    pub files_written: Vec<String>,
    pub source_staged_root: PathBuf,
    pub target_xampp_root: String,
}

pub struct ConfigPackageOptions {
    pub work_root: PathBuf,
    pub staged_version: String,
    /// Final installation path after cutover (e.g. D:/xampp).
    pub target_xampp_root: String,
}

pub fn build_config_package(opts: ConfigPackageOptions) -> Result<ConfigPackageReport> {
    let staged = crate::stage::staged_xampp_root(&opts.work_root, &opts.staged_version);
    if !staged.is_dir() {
        return Err(MigrateError::Other(format!(
            "staged tree missing: {}",
            staged.display()
        )));
    }

    let target = normalize_target_root(&opts.target_xampp_root)?;
    let layout = WorkspaceLayout::new(opts.work_root.clone());
    layout.ensure_dirs()?;
    let stamp = Utc::now().format("%Y%m%d-%H%M%S-fff");
    let package_dir = layout
        .reports
        .join(format!("ConfigPackage-{stamp}"));

    let mut files_written = Vec::new();
    for rel in PACKAGE_FILES {
        let src = staged.join(rel);
        if !src.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&src).map_err(MigrateError::from)?;
        let rewritten = rewrite_paths(&text, &target);
        let adjusted = adjust_ini_extensions(&rewritten, rel, &target);
        let dest = package_dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, adjusted)?;
        files_written.push(rel.replace('\\', "/"));
    }

    if files_written.is_empty() {
        return Err(MigrateError::Other(
            "no config files copied from staged tree".into(),
        ));
    }

    let manifest = ConfigPackageReport {
        created_at: Utc::now(),
        package_dir: package_dir.clone(),
        files_written,
        source_staged_root: staged,
        target_xampp_root: target,
    };
    std::fs::write(
        package_dir.join("package-manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;
    Ok(manifest)
}

fn normalize_target_root(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches(['\\', '/']);
    let bytes = trimmed.as_bytes();
    if bytes.len() < 3 || bytes[1] != b':' {
        return Err(MigrateError::Other(
            "target root must be a Windows drive path like D:/xampp".into(),
        ));
    }
    Ok(trimmed.replace('\\', "/"))
}

fn rewrite_paths(text: &str, target: &str) -> String {
    let patterns = [
        (r"D:/xampp", target),
        (r"D:\xampp", target),
        (r"d:/xampp", target),
        (r"d:\xampp", target),
        (r"C:/xampp", target),
        (r"C:\xampp", target),
    ];
    let mut out = text.to_string();
    for (from, to) in patterns {
        out = out.replace(from, to);
    }
    // MariaDB staging port → production default in my.ini only when clearly present.
    out = out.replace("port=3307", "port=3306");
    out = out.replace("port=3309", "port=3306");
    out
}

fn adjust_ini_extensions(text: &str, rel: &str, target: &str) -> String {
    if !rel.ends_with("php.ini") {
        return text.to_string();
    }
    let ext_dir = format!("{}/php/ext", target.trim_end_matches('/'));
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let mut saw_extension_dir = false;
    for line in &mut lines {
        let t = line.trim();
        if t.starts_with("extension_dir") {
            *line = format!("extension_dir = \"{}\"", ext_dir);
            saw_extension_dir = true;
        }
    }
    if !saw_extension_dir {
        lines.push(format!("extension_dir = \"{}\"", ext_dir));
    }
    lines.join("\r\n")
}
