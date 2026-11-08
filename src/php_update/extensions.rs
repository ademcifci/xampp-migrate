//! Compare PHP extensions between an old and new `php` folder and optionally
//! enable missing ones in production's `php.ini`.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{MigrateError, Result};
use crate::php_update::prepare::{enabled_extensions, extension_file_name};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionKind {
    Extension,
    ZendExtension,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionStatus {
    AlreadyEnabled,
    AvailableToEnable,
    MissingDll,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtensionReconcileItem {
    pub ini_value: String,
    pub dll: String,
    pub kind: ExtensionKind,
    pub status: ExtensionStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtensionReconcileReport {
    /// e.g. `staged_preview`, `post_cutover`, `php_prepared`, `php_post`
    pub mode: String,
    pub old_php_root: String,
    pub new_php_root: String,
    pub read_only: bool,
    pub items: Vec<ExtensionReconcileItem>,
}

pub fn staged_php_root(work_root: &Path, staged_version: &str) -> PathBuf {
    work_root
        .join("staged")
        .join(format!("xampp-{staged_version}"))
        .join("xampp")
        .join("php")
}

fn read_ini(php_root: &Path) -> Result<String> {
    std::fs::read_to_string(php_root.join("php.ini")).map_err(|e| {
        MigrateError::Other(format!("couldn't read {}: {e}", php_root.join("php.ini").display()))
    })
}

fn enabled_with_kind(ini: &str) -> Vec<(ExtensionKind, String)> {
    ini.lines()
        .filter_map(|line| {
            let line = line.split(';').next()?.trim();
            let (key, value) = line.split_once('=')?;
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim().trim_matches('"').trim().to_string();
            if value.is_empty() {
                return None;
            }
            match key.as_str() {
                "extension" => Some((ExtensionKind::Extension, value)),
                "zend_extension" => Some((ExtensionKind::ZendExtension, value)),
                _ => None,
            }
        })
        .collect()
}

fn extension_key(value: &str) -> String {
    extension_file_name(value).to_ascii_lowercase()
}

fn enabled_keys(ini: &str) -> std::collections::BTreeSet<String> {
    enabled_extensions(ini)
        .iter()
        .map(|v| extension_key(v))
        .collect()
}

fn dll_available(kind: ExtensionKind, ini_value: &str, new_php: &Path, old_php: &Path) -> bool {
    let dll = extension_file_name(ini_value);
    let ext = new_php.join("ext");
    if kind == ExtensionKind::ZendExtension {
        let path = Path::new(ini_value);
        if path.is_file() {
            return true;
        }
        if ext.join(&dll).is_file() {
            return true;
        }
        return old_php.join("ext").join(&dll).is_file();
    }
    ext.join(&dll).is_file()
}

pub fn reconcile(
    old_php: &Path,
    new_php: &Path,
    mode: &str,
    read_only: bool,
) -> Result<ExtensionReconcileReport> {
    if !old_php.join("php.ini").is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "no php.ini under {}",
            old_php.display()
        )));
    }
    if !new_php.join("php.ini").is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "no php.ini under {}",
            new_php.display()
        )));
    }
    let old_ini = read_ini(old_php)?;
    let new_ini = read_ini(new_php)?;
    let new_enabled = enabled_keys(&new_ini);
    let mut items = Vec::new();
    for (kind, ini_value) in enabled_with_kind(&old_ini) {
        let dll = extension_file_name(&ini_value);
        let key = extension_key(&ini_value);
        let status = if new_enabled.contains(&key) {
            ExtensionStatus::AlreadyEnabled
        } else if dll_available(kind, &ini_value, new_php, old_php) {
            ExtensionStatus::AvailableToEnable
        } else {
            ExtensionStatus::MissingDll
        };
        items.push(ExtensionReconcileItem {
            ini_value,
            dll,
            kind,
            status,
        });
    }
    Ok(ExtensionReconcileReport {
        mode: mode.to_string(),
        old_php_root: old_php.display().to_string(),
        new_php_root: new_php.display().to_string(),
        read_only,
        items,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtensionApplyReport {
    pub enabled: Vec<String>,
    pub skipped: Vec<String>,
}

pub fn apply_extensions(php_ini: &Path, selections: &[String]) -> Result<ExtensionApplyReport> {
    let mut content = std::fs::read_to_string(php_ini).map_err(|e| {
        MigrateError::Other(format!("couldn't read {}: {e}", php_ini.display()))
    })?;
    let already = enabled_extensions(&content)
        .iter()
        .map(|v| extension_key(v))
        .collect::<std::collections::BTreeSet<_>>();
    let mut enabled = Vec::new();
    let mut skipped = Vec::new();
    for sel in selections {
        let key = extension_key(sel);
        if already.contains(&key) {
            skipped.push(sel.clone());
            continue;
        }
        if uncomment_extension(&mut content, sel) || append_extension(&mut content, sel) {
            enabled.push(sel.clone());
        } else {
            skipped.push(sel.clone());
        }
    }
    std::fs::write(php_ini, &content).map_err(|e| {
        MigrateError::Other(format!("couldn't write {}: {e}", php_ini.display()))
    })?;
    Ok(ExtensionApplyReport {
        enabled,
        skipped,
    })
}

fn uncomment_extension(content: &mut String, ini_value: &str) -> bool {
    let needle = ini_value.trim();
    let mut lines: Vec<String> = content.lines().map(String::from).collect();
    let mut changed = false;
    for line in &mut lines {
        let trimmed = line.trim_start();
        if !trimmed.starts_with(';') {
            continue;
        }
        let rest = trimmed.trim_start_matches(';').trim_start();
        let Some((key, value)) = rest.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if key != "extension" && key != "zend_extension" {
            continue;
        }
        let value = value.trim().trim_matches('"').trim();
        if value == needle || extension_key(value) == extension_key(needle) {
            *line = rest.to_string();
            changed = true;
        }
    }
    if changed {
        *content = lines.join("\n");
        if content.ends_with('\n') || lines.is_empty() {
            // preserve trailing newline when original had one
        } else if content.contains('\n') {
            content.push('\n');
        }
    }
    changed
}

fn append_extension(content: &mut String, ini_value: &str) -> bool {
    let key = if ini_value.contains('\\') || ini_value.contains('/') {
        "zend_extension"
    } else if ini_value.to_ascii_lowercase().ends_with(".dll") {
        "extension"
    } else {
        "extension"
    };
    let line = if key == "zend_extension" && (ini_value.contains('\\') || ini_value.contains('/')) {
        format!("{key}=\"{ini_value}\"")
    } else {
        format!("{key}={ini_value}")
    };
    if !content.ends_with('\n') && !content.is_empty() {
        content.push('\n');
    }
    if !content.is_empty() && !content.ends_with("\n\n") {
        content.push('\n');
    }
    content.push_str("; enabled by XAMPP Toolbox extension review\n");
    content.push_str(&line);
    content.push('\n');
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reconcile_flags_missing_and_available() {
        let dir = std::env::temp_dir().join(format!(
            "xampp-ext-reconcile-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let old = dir.join("old");
        let new = dir.join("new");
        fs::create_dir_all(old.join("ext")).unwrap();
        fs::create_dir_all(new.join("ext")).unwrap();
        fs::write(
            old.join("php.ini"),
            "[PHP]\nextension=curl\nextension=ldap\n;extension=sqlite3\n",
        )
        .unwrap();
        fs::write(new.join("ext/php_curl.dll"), b"x").unwrap();
        fs::write(
            new.join("php.ini"),
            "[PHP]\n;extension=curl\n",
        )
        .unwrap();
        let report = reconcile(&old, &new, "test", true).unwrap();
        assert_eq!(report.items.len(), 2);
        let curl = report.items.iter().find(|i| i.ini_value == "curl").unwrap();
        assert_eq!(curl.status, ExtensionStatus::AvailableToEnable);
        let ldap = report.items.iter().find(|i| i.ini_value == "ldap").unwrap();
        assert_eq!(ldap.status, ExtensionStatus::MissingDll);
    }

    #[test]
    fn apply_uncomments_or_appends() {
        let dir = std::env::temp_dir().join(format!(
            "xampp-ext-apply-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let ini = dir.join("php.ini");
        fs::write(&ini, "[PHP]\n;extension=curl\n").unwrap();
        let r = apply_extensions(&ini, &["curl".into()]).unwrap();
        assert_eq!(r.enabled, vec!["curl"]);
        let text = fs::read_to_string(&ini).unwrap();
        assert!(text.contains("extension=curl"));
        assert!(!text.contains(";extension=curl"));
        let r2 = apply_extensions(&ini, &["openssl".into()]).unwrap();
        assert_eq!(r2.enabled, vec!["openssl"]);
    }
}
