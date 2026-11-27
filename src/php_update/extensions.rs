//! Compare PHP extensions between an old and new `php` folder and optionally
//! enable missing ones in production's `php.ini`.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::component_version::ComponentVersion as PhpVersion;
use crate::error::{MigrateError, Result};
use crate::php_update::prepare::{enabled_extensions, extension_file_name};
use crate::php_update::release::{extracted_dir, find_pinned};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionKind {
    Extension,
    ZendExtension,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionRepairSource {
    AlreadyPresent,
    OldPhp,
    WindowsPhpNet,
    Unavailable,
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
    pub repair_source: ExtensionRepairSource,
    pub repair_note: Option<String>,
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
        MigrateError::Other(format!(
            "couldn't read {}: {e}",
            php_root.join("php.ini").display()
        ))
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

pub(crate) fn extension_key(value: &str) -> String {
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
    work_root: Option<&Path>,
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
        let (repair_source, repair_note) = match status {
            ExtensionStatus::AlreadyEnabled | ExtensionStatus::AvailableToEnable => {
                (ExtensionRepairSource::AlreadyPresent, None)
            }
            ExtensionStatus::MissingDll => plan_repair_source(old_php, new_php, work_root, &dll),
        };
        items.push(ExtensionReconcileItem {
            ini_value,
            dll,
            kind,
            status,
            repair_source,
            repair_note,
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
    let mut content = std::fs::read_to_string(php_ini)
        .map_err(|e| MigrateError::Other(format!("couldn't read {}: {e}", php_ini.display())))?;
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
    // Nothing enabled: the file is left exactly as it is. Otherwise it is
    // replaced whole (never truncated in place), so a failed write keeps the
    // original.
    if !enabled.is_empty() {
        crate::safety_io::atomic_write(php_ini, content.as_bytes()).map_err(|e| {
            MigrateError::Other(format!("couldn't write {}: {e}", php_ini.display()))
        })?;
    }
    Ok(ExtensionApplyReport { enabled, skipped })
}

/// What PHP prints at startup with `php_root`'s own `php.ini` in place (an
/// extension that won't load, a setting it rejects): empty when it starts
/// cleanly. Deprecation notices don't count.
pub fn php_startup_problems(php_root: &Path) -> Result<Vec<String>> {
    let exe = php_root.join("php.exe");
    let mut cmd = crate::platform::command(&exe);
    cmd.args([
        "-d",
        "display_errors=1",
        "-d",
        "display_startup_errors=1",
        "-d",
        "log_errors=1",
        "-d",
        "error_log=",
        "-v",
    ])
    .current_dir(php_root);
    let out = crate::platform::output_with_timeout(&mut cmd, crate::platform::PROBE_TIMEOUT)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                MigrateError::ToolMissing(format!("{}: {e}", exe.display()))
            } else {
                MigrateError::GateBlocked(format!(
                    "PHP didn't finish starting with this php.ini ({e})"
                ))
            }
        })?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let mut problems: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|l| {
            let l = l.to_ascii_lowercase();
            l.contains("warning") || l.contains("fatal") || l.contains("unable to load")
        })
        .map(String::from)
        .collect();
    problems.dedup();
    if problems.is_empty() && !out.status.success() {
        problems.push(format!("php -v exited with {}", out.status));
    }
    Ok(problems)
}

/// Uncomments the matching `;extension=` lines. Every other line, and each
/// line's own ending (CRLF or LF), stays byte for byte as it was.
fn uncomment_extension(content: &mut String, ini_value: &str) -> bool {
    let needle = ini_value.trim();
    let mut out = String::with_capacity(content.len());
    let mut changed = false;
    for raw in content.split_inclusive('\n') {
        let (line, eol) = match raw.strip_suffix("\r\n") {
            Some(line) => (line, "\r\n"),
            None => match raw.strip_suffix('\n') {
                Some(line) => (line, "\n"),
                None => (raw, ""),
            },
        };
        let trimmed = line.trim_start();
        let matched = trimmed.starts_with(';') && {
            let rest = trimmed.trim_start_matches(';').trim_start();
            rest.split_once('=').is_some_and(|(key, value)| {
                let key = key.trim().to_ascii_lowercase();
                let value = value.trim().trim_matches('"').trim();
                (key == "extension" || key == "zend_extension")
                    && (value == needle || extension_key(value) == extension_key(needle))
            })
        };
        if matched {
            out.push_str(trimmed.trim_start_matches(';').trim_start());
            out.push_str(eol);
            changed = true;
        } else {
            out.push_str(raw);
        }
    }
    if changed {
        *content = out;
    }
    changed
}

pub fn php_root_version(php_root: &Path) -> Option<PhpVersion> {
    let exe = php_root.join("php.exe");
    if !exe.is_file() {
        return None;
    }
    let out = crate::platform::output_with_timeout(
        crate::platform::command(&exe).args(["-d", "log_errors=0", "-n", "-v"]),
        crate::platform::SHORT_TIMEOUT,
    )
    .ok()?;
    PhpVersion::from_php_v(&String::from_utf8_lossy(&out.stdout))
}

fn ext_has(php_root: &Path, dll: &str) -> bool {
    php_root.join("ext").join(dll).is_file()
}

pub fn versions_allow_old_ext_copy(old: &PhpVersion, new: &PhpVersion) -> bool {
    old.major == new.major && old.minor == new.minor
}

fn local_official_tree(work_root: &Path, ver: &PhpVersion) -> Option<PathBuf> {
    let requested = ver.to_string();
    if let Some(pin) = find_pinned(work_root, &requested) {
        let dir = extracted_dir(work_root, &pin);
        if dir.join("php.exe").is_file() {
            return Some(dir);
        }
    }
    None
}

pub fn plan_repair_source(
    old_php: &Path,
    new_php: &Path,
    work_root: Option<&Path>,
    dll: &str,
) -> (ExtensionRepairSource, Option<String>) {
    let old_ver = php_root_version(old_php);
    let new_ver = php_root_version(new_php);
    if ext_has(new_php, dll) {
        return (ExtensionRepairSource::AlreadyPresent, None);
    }
    if ext_has(old_php, dll) {
        if let (Some(o), Some(n)) = (&old_ver, &new_ver) {
            if versions_allow_old_ext_copy(o, n) {
                return (ExtensionRepairSource::OldPhp, None);
            }
            return (
                ExtensionRepairSource::Unavailable,
                Some(format!(
                    "your old PHP is {o} but the new tree is {n}; extension DLLs can't be copied across lines"
                )),
            );
        }
        return (
            ExtensionRepairSource::OldPhp,
            Some("PHP version unknown; repair may refuse an incompatible copy".into()),
        );
    }
    if let (Some(work), Some(ver)) = (work_root, new_ver.as_ref()) {
        if let Some(tree) = local_official_tree(work, ver) {
            if ext_has(&tree, dll) {
                return (
                    ExtensionRepairSource::WindowsPhpNet,
                    Some(format!("cached build at {}", tree.display())),
                );
            }
        }
    }
    if new_ver.is_some() {
        return (
            ExtensionRepairSource::WindowsPhpNet,
            Some("download from windows.php.net when you repair".into()),
        );
    }
    (
        ExtensionRepairSource::Unavailable,
        Some("couldn't read php.exe version in the new PHP folder".into()),
    )
}

fn append_extension(content: &mut String, ini_value: &str) -> bool {
    let key = if ini_value.contains('\\') || ini_value.contains('/') {
        "zend_extension"
    } else {
        "extension"
    };
    let line = if key == "zend_extension" && (ini_value.contains('\\') || ini_value.contains('/')) {
        format!("{key}=\"{ini_value}\"")
    } else {
        format!("{key}={ini_value}")
    };
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if !content.ends_with('\n') && !content.is_empty() {
        content.push_str(eol);
    }
    if !content.is_empty() && !content.ends_with("\n\n") && !content.ends_with("\r\n\r\n") {
        content.push_str(eol);
    }
    content.push_str("; enabled by XAMPP Toolbox extension review");
    content.push_str(eol);
    content.push_str(&line);
    content.push_str(eol);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn plan_repair_prefers_old_when_compatible() {
        let dir = std::env::temp_dir().join(format!(
            "xampp-ext-plan-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let old = dir.join("old");
        let new = dir.join("new");
        fs::create_dir_all(old.join("ext")).unwrap();
        fs::create_dir_all(new.join("ext")).unwrap();
        fs::write(old.join("ext/php_ldap.dll"), b"x").unwrap();
        let (src, _) = plan_repair_source(&old, &new, None, "php_ldap.dll");
        assert_eq!(src, ExtensionRepairSource::OldPhp);
        let _ = fs::remove_dir_all(&dir);
    }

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
        fs::write(new.join("php.ini"), "[PHP]\n;extension=curl\n").unwrap();
        let report = reconcile(&old, &new, "test", true, None).unwrap();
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

    #[test]
    fn enabling_extensions_keeps_the_files_line_endings() {
        let dir =
            std::env::temp_dir().join(format!("xampp-ext-crlf-{:016x}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let ini = dir.join("php.ini");
        fs::write(&ini, "[PHP]\r\n;extension=curl\r\nmemory_limit=128M\r\n").unwrap();
        let r = apply_extensions(&ini, &["curl".into(), "intl".into()]).unwrap();
        assert_eq!(r.enabled, vec!["curl", "intl"]);
        let text = fs::read_to_string(&ini).unwrap();
        assert!(
            !text.replace("\r\n", "").contains('\n'),
            "every line still ends CRLF: {text:?}"
        );
        assert!(
            text.contains("\r\nextension=curl\r\nmemory_limit=128M\r\n"),
            "{text:?}"
        );
        assert!(text.ends_with("extension=intl\r\n"), "{text:?}");
        // LF files stay LF, and a mixed file keeps each line's own ending.
        fs::write(&ini, "[PHP]\n;extension=curl\r\nx=1\n").unwrap();
        apply_extensions(&ini, &["curl".into()]).unwrap();
        assert_eq!(
            fs::read_to_string(&ini).unwrap(),
            "[PHP]\nextension=curl\r\nx=1\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_to_enable_leaves_the_file_untouched() {
        let dir =
            std::env::temp_dir().join(format!("xampp-ext-noop-{:016x}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let ini = dir.join("php.ini");
        fs::write(&ini, "[PHP]\r\nextension=curl").unwrap();
        let before = fs::metadata(&ini).unwrap().modified().unwrap();
        let r = apply_extensions(&ini, &["curl".into()]).unwrap();
        assert!(r.enabled.is_empty());
        assert_eq!(fs::read_to_string(&ini).unwrap(), "[PHP]\r\nextension=curl");
        assert_eq!(fs::metadata(&ini).unwrap().modified().unwrap(), before);
        let _ = fs::remove_dir_all(&dir);
    }
}
