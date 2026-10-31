//! Generates a cutover config package (php.ini, my.ini, phpMyAdmin) with path rewrites.
//! Does not overwrite live or staged trees until explicitly approved in a future command.

use chrono::Utc;
use regex::Regex;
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
    #[serde(default)]
    pub warnings: Vec<String>,
}

pub struct ConfigPackageOptions {
    pub work_root: PathBuf,
    pub staged_version: String,
    /// Final installation path after cutover (e.g. D:/xampp).
    pub target_xampp_root: String,
}

pub fn build_config_package(opts: ConfigPackageOptions) -> Result<ConfigPackageReport> {
    crate::safety_io::separate(std::path::Path::new(&opts.target_xampp_root), &opts.work_root)?;
    let _operation = crate::work_root_guard::assert_independent_work_root_access(&opts.work_root, "build a config package")?;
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
    let mut warnings = Vec::new();
    for rel in PACKAGE_FILES {
        let pristine = crate::isolate::isolation_backup_dir(&opts.work_root, &opts.staged_version).join(rel);
        let src = if *rel == crate::isolate::PHPMYADMIN_CONFIG && pristine.is_file() {
            pristine
        } else { staged.join(rel) };
        if !src.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&src).map_err(MigrateError::from)?;
        if *rel == crate::isolate::PHPMYADMIN_CONFIG && text.contains(crate::isolate::PHPMYADMIN_ISOLATED_NOTE) {
            return Err(MigrateError::GateBlocked("phpMyAdmin's pristine config is missing; re-stage and isolate again".into()));
        }
        let (rewritten, substitutions) = crate::path_rewrite::rewrite_known_roots(&text, None, &target);
        let rewritten = rewrite_staging_ports(&rewritten);
        let adjusted = adjust_ini_extensions(&rewritten, rel, &target);
        let dest = package_dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, adjusted)?;
        files_written.push(rel.replace('\\', "/"));

        // phpMyAdmin's config.inc.php legitimately may contain no absolute
        // XAMPP root path; php.ini/my.ini always should.
        if substitutions == 0 && (rel.ends_with("php.ini") || rel.ends_with("my.ini")) {
            warnings.push(format!(
                "no path substitutions made in {rel}; the staged file may use an \
                 install root this tool doesn't recognize — verify its paths manually \
                 before applying this config package"
            ));
        }
        if rel.ends_with("my.ini") && still_references_test_port(&rewritten) {
            warnings.push(format!(
                "{rel} still references the isolated test port (3307/3309) after the \
                 revert rewrite — do not apply this config package until the port is \
                 fixed manually"
            ));
        }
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
        warnings,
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
            "target root must be an absolute Windows drive path (e.g. C:/xampp)".into(),
        ));
    }
    Ok(trimmed.replace('\\', "/"))
}

/// MariaDB staging port → production default in my.ini only when clearly present.
///
/// Matches `port` on its own line with any amount of whitespace around `=`
/// (XAMPP's stock my.ini uses e.g. `port            = 3306` under [client]
/// and `port= 3306` under [mysqld]) rather than the exact substring
/// `port=3307`, which those real-world lines don't contain.
pub(crate) fn rewrite_staging_ports(text: &str) -> String {
    let re = Regex::new(r"(?m)^(\s*port\s*=\s*)(3307|3309)\s*$").unwrap();
    re.replace_all(text, "${1}3306").to_string()
}

/// True if `text` still has an active (uncommented) line pointing at the
/// isolated/test MariaDB port after `rewrite_staging_ports` has run —
/// signals that the revert didn't fully apply and the file needs review
/// before being used in production.
pub(crate) fn still_references_test_port(text: &str) -> bool {
    Regex::new(r"(?m)^\s*port\s*=\s*(3307|3309)\s*$")
        .unwrap()
        .is_match(text)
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

#[cfg(test)]
mod tests {
    use super::*;

    // Exact line formats from a real stock XAMPP my.ini: [client] uses
    // padded alignment, [mysqld] has no space before '='. A naive
    // `.replace("port=3307", "port=3306")` matches neither.
    const ISOLATED_MY_INI: &str = "[client]\r\nport            = 3307\r\n[mysqld]\r\nport= 3307\r\n";

    #[test]
    fn reverts_test_port_regardless_of_surrounding_whitespace() {
        let out = rewrite_staging_ports(ISOLATED_MY_INI);
        assert!(!still_references_test_port(&out), "{out}");
        assert!(out.contains("port            = 3306"));
        assert!(out.contains("port= 3306"));
    }

    #[test]
    fn detects_leftover_test_port_reference() {
        assert!(still_references_test_port(ISOLATED_MY_INI));
        assert!(!still_references_test_port(&rewrite_staging_ports(ISOLATED_MY_INI)));
    }

    #[test]
    fn leaves_unrelated_port_like_text_alone() {
        let text = "; port=3307 is just a comment example, not a directive";
        assert_eq!(rewrite_staging_ports(text), text);
    }
}
