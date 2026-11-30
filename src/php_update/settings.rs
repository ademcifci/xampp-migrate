//! Read and prepare PHP settings without changing the install.
use crate::error::{MigrateError, Result, TextEncoding};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

const KEYS: &[&str] = &[
    "memory_limit",
    "upload_max_filesize",
    "post_max_size",
    "max_execution_time",
    "max_input_time",
    "max_input_vars",
    "display_errors",
    "error_reporting",
    "date.timezone",
    "opcache.enable",
    "opcache.validate_timestamps",
];
const ERROR_PRESETS: &[&str] = &[
    "E_ALL",
    "E_ALL & ~E_DEPRECATED & ~E_USER_DEPRECATED",
    "E_ALL & ~E_DEPRECATED & ~E_USER_DEPRECATED & ~E_NOTICE & ~E_USER_NOTICE",
    "E_ERROR | E_PARSE | E_CORE_ERROR | E_COMPILE_ERROR | E_USER_ERROR",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SettingsChanges {
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    #[serde(default)]
    pub extensions: BTreeMap<String, bool>,
    #[serde(default)]
    pub xdebug: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct ExtensionView {
    pub name: String,
    pub enabled: bool,
    pub available: bool,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct SettingsView {
    pub ini_hash: String,
    pub values: BTreeMap<String, String>,
    pub defaults: BTreeMap<String, String>,
    pub timezones: Vec<String>,
    pub extensions: Vec<ExtensionView>,
    pub warnings: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingChange {
    pub key: String,
    pub old: Option<String>,
    pub new: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct PreparedSettings {
    #[serde(skip)]
    pub bytes: Vec<u8>,
    pub changes: Vec<SettingChange>,
    pub warnings: Vec<String>,
    pub expected_modules: Vec<String>,
}

fn blocked(s: impl Into<String>) -> MigrateError {
    MigrateError::GateBlocked(s.into())
}
fn php_output(root: &Path, args: &[&str]) -> Result<std::process::Output> {
    let php = root.join("php");
    let exe = php.join("php.exe");
    let mut command = crate::platform::command(&exe);
    command.args(args).current_dir(&php);
    crate::platform::output_with_timeout(&mut command, crate::platform::PROBE_TIMEOUT)
        .map_err(|e| blocked(format!("couldn't run {}: {e}", exe.display())))
}
fn runtime(root: &Path) -> Result<(BTreeMap<String, String>, Vec<String>)> {
    let script = "$k=['memory_limit','upload_max_filesize','post_max_size','max_execution_time','max_input_time','max_input_vars','display_errors','error_reporting','date.timezone','opcache.enable','opcache.validate_timestamps'];$v=[];foreach($k as $x){$v[$x]=(string)ini_get($x);}echo json_encode(['defaults'=>$v,'timezones'=>timezone_identifiers_list()]);";
    let out = php_output(root, &["-n", "-r", script])?;
    if !out.status.success() {
        return Err(blocked(format!(
            "PHP defaults probe failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    #[derive(Deserialize)]
    struct Probe {
        defaults: BTreeMap<String, String>,
        timezones: Vec<String>,
    }
    let result: Probe = serde_json::from_slice(&out.stdout)
        .map_err(|e| blocked(format!("PHP defaults probe returned invalid data: {e}")))?;
    Ok((result.defaults, result.timezones))
}
fn extension_probe(root: &Path, name: &str) -> (bool, Option<String>) {
    let extension = format!(
        "extension={}",
        root.join("php/ext")
            .join(format!("php_{name}.dll"))
            .display()
    );
    match php_output(root, &["-n", "-d", &extension, "-v"]) {
        Ok(out) => {
            let detail = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&out.stdout)
            );
            if out.status.success()
                && !detail.to_ascii_lowercase().contains("warning")
                && !detail.to_ascii_lowercase().contains("unable to load")
            {
                (true, None)
            } else {
                (
                    false,
                    Some(
                        detail
                            .lines()
                            .find(|s| !s.trim().is_empty())
                            .unwrap_or("PHP could not load this extension")
                            .trim()
                            .to_string(),
                    ),
                )
            }
        }
        Err(e) => (false, Some(e.to_string())),
    }
}
fn from_bytes(root: &Path, bytes: &[u8]) -> Result<SettingsView> {
    let (text, _) = TextEncoding::decode(bytes);
    let (defaults, timezones) = runtime(root)?;
    let mut values = BTreeMap::new();
    for &key in KEYS {
        values.insert(
            key.into(),
            crate::ini_edit::value(&text, key)?
                .or_else(|| defaults.get(key).cloned())
                .unwrap_or_default(),
        );
    }
    let enabled = crate::php_update::prepare::enabled_extensions(&text);
    let mut extensions = Vec::new();
    let dir = root.join("php/ext");
    for entry in std::fs::read_dir(&dir).map_err(|e| MigrateError::io_at(&dir, &e))? {
        let entry = entry.map_err(|e| MigrateError::io_at(&dir, &e))?;
        if !entry
            .file_type()
            .map_err(|e| MigrateError::io_at(&entry.path(), &e))?
            .is_file()
        {
            continue;
        }
        let filename = entry.file_name().to_string_lossy().to_string();
        let lower = filename.to_ascii_lowercase();
        let Some(name) = lower
            .strip_prefix("php_")
            .and_then(|s| s.strip_suffix(".dll"))
        else {
            continue;
        };
        if name.starts_with("xdebug") || name == "opcache" {
            continue;
        }
        let (available, reason) = extension_probe(root, name);
        extensions.push(ExtensionView {
            name: name.into(),
            enabled: enabled.iter().any(|v| {
                crate::php_update::extensions::extension_key(v)
                    == crate::php_update::extensions::extension_key(name)
            }),
            available,
            reason,
        });
    }
    extensions.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(SettingsView {
        ini_hash: crate::hash::sha256_bytes(bytes),
        values,
        defaults,
        timezones,
        extensions,
        warnings: Vec::new(),
    })
}
pub fn read(root: &Path) -> Result<SettingsView> {
    let path = root.join("php/php.ini");
    let bytes = std::fs::read(&path).map_err(|e| MigrateError::io_at(&path, &e))?;
    from_bytes(root, &bytes)
}
fn size(value: &str, unlimited: bool) -> Option<Option<u64>> {
    let v = value.trim();
    if unlimited && v == "-1" {
        return Some(None);
    }
    let (n, mult) = match v.as_bytes().last().copied() {
        Some(b'k' | b'K') => (&v[..v.len() - 1], 1024_u64),
        Some(b'm' | b'M') => (&v[..v.len() - 1], 1024_u64.pow(2)),
        Some(b'g' | b'G') => (&v[..v.len() - 1], 1024_u64.pow(3)),
        _ => (v, 1),
    };
    n.parse::<u64>().ok()?.checked_mul(mult).map(Some)
}
fn checked(key: &str, value: &str, zones: &[String]) -> Result<()> {
    let invalid = || blocked(format!("invalid value for {key}: {value}"));
    if value.contains(['\n', '\r', '\0']) || value.contains("${") {
        return Err(invalid());
    }
    match key {
        "memory_limit" => {
            let x = size(value, true).ok_or_else(invalid)?;
            if x.is_some_and(|v| v < 32 * 1024 * 1024) {
                return Err(invalid());
            }
        }
        "upload_max_filesize" | "post_max_size" => {
            if size(value, false).flatten().is_none() {
                return Err(invalid());
            }
        }
        "max_execution_time" | "max_input_time" => {
            if value.parse::<u32>().ok().is_none_or(|v| v > 3600) {
                return Err(invalid());
            }
        }
        "max_input_vars" => {
            if value
                .parse::<u32>()
                .ok()
                .is_none_or(|v| !(100..=100000).contains(&v))
            {
                return Err(invalid());
            }
        }
        "display_errors" | "opcache.enable" | "opcache.validate_timestamps" => {
            if value != "On" && value != "Off" {
                return Err(invalid());
            }
        }
        "error_reporting" => {
            if !ERROR_PRESETS.contains(&value) {
                return Err(invalid());
            }
        }
        "date.timezone" => {
            if !zones.iter().any(|z| z == value) {
                return Err(invalid());
            }
        }
        _ => return Err(blocked(format!("setting {key} is not editable"))),
    }
    Ok(())
}
pub fn prepare(
    root: &Path,
    changes: &SettingsChanges,
    expected_hash: &str,
) -> Result<PreparedSettings> {
    let path = root.join("php/php.ini");
    let bytes = std::fs::read(&path).map_err(|e| MigrateError::io_at(&path, &e))?;
    if crate::hash::sha256_bytes(&bytes) != expected_hash {
        return Err(blocked(
            "php.ini changed since it was read; reload settings",
        ));
    }
    let view = from_bytes(root, &bytes)?;
    let (mut text, encoding) = TextEncoding::decode(&bytes);
    let mut report = Vec::new();
    let mut values = view.values.clone();
    for (key, value) in &changes.settings {
        checked(key, value, &view.timezones)?;
        let old = crate::ini_edit::value(&text, key)?;
        let section = if key == "date.timezone" {
            "date"
        } else if key.starts_with("opcache.") {
            "opcache"
        } else {
            "php"
        };
        crate::ini_edit::put(&mut text, key, section, value)?;
        if old.as_deref() != Some(value) {
            report.push(SettingChange {
                key: key.clone(),
                old,
                new: value.clone(),
            });
        }
        values.insert(key.clone(), value.clone());
    }
    let mut expected_modules = Vec::new();
    for (name, enabled) in &changes.extensions {
        let ext = view
            .extensions
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| blocked(format!("unknown extension {name}")))?;
        if *enabled && !ext.available {
            return Err(blocked(format!(
                "{name} is unavailable: {}",
                ext.reason.as_deref().unwrap_or("could not load")
            )));
        }
        crate::ini_edit::toggle_extension(&mut text, &ext.name, *enabled, false)?;
        if ext.enabled != *enabled {
            report.push(SettingChange {
                key: format!("extension:{}", ext.name),
                old: Some(ext.enabled.to_string()),
                new: enabled.to_string(),
            });
        }
        if *enabled {
            expected_modules.push(ext.name.clone());
        }
    }
    if changes
        .settings
        .get("opcache.enable")
        .is_some_and(|v| v == "On")
    {
        crate::ini_edit::toggle_extension(&mut text, "opcache", true, true)?;
        expected_modules.push("opcache".into());
    }
    let mut warnings = Vec::new();
    let getsize = |key: &str| {
        values
            .get(key)
            .and_then(|v| size(v, key == "memory_limit"))
            .flatten()
    };
    if getsize("post_max_size")
        .zip(getsize("upload_max_filesize"))
        .is_some_and(|(p, u)| p < u)
    {
        warnings.push("post_max_size is smaller than upload_max_filesize".into());
    }
    if let Some(m) = getsize("memory_limit") {
        for key in ["post_max_size", "upload_max_filesize"] {
            if getsize(key).is_some_and(|v| v > m) {
                warnings.push(format!("{key} exceeds memory_limit"));
            }
        }
    }
    for key in ["max_execution_time", "max_input_time"] {
        if values.get(key).is_some_and(|v| v == "0") {
            warnings.push(format!("{key} has no time limit"));
        }
    }
    if values
        .get("display_errors")
        .is_some_and(|v| v.eq_ignore_ascii_case("on") || v == "1")
    {
        warnings.push("display_errors can expose paths and errors to site visitors".into());
    }
    if values
        .get("opcache.validate_timestamps")
        .is_some_and(|v| v.eq_ignore_ascii_case("off") || v == "0")
    {
        warnings.push("PHP file edits may not appear until Apache restarts".into());
    }
    Ok(PreparedSettings {
        bytes: encoding.encode(&text)?,
        changes: report,
        warnings,
        expected_modules,
    })
}

/// Prepare Xdebug directives without touching unrelated Zend extensions.
pub fn with_xdebug(bytes: &[u8], enabled: bool) -> Result<Vec<u8>> {
    let (mut text, encoding) = TextEncoding::decode(bytes);
    crate::ini_edit::toggle_extension(&mut text, "xdebug", false, true)?;
    if enabled {
        crate::ini_edit::toggle_extension(&mut text, "xdebug", true, true)?;
        for (key, value) in [
            ("xdebug.mode", "debug"),
            ("xdebug.client_port", "9003"),
            ("xdebug.start_with_request", "trigger"),
        ] {
            crate::ini_edit::put(&mut text, key, "xdebug", value)?;
        }
    } else {
        crate::ini_edit::comment_prefix(&mut text, "xdebug.")?;
    }
    encoding.encode(&text)
}

#[cfg(test)]
mod settings_tests {
    use super::*;
    #[test]
    fn settings_limits_and_presets_are_checked() {
        assert!(checked("memory_limit", "31M", &[]).is_err());
        assert!(checked("memory_limit", "32M", &[]).is_ok());
        assert!(checked("memory_limit", "-1", &[]).is_ok());
        assert!(checked("max_execution_time", "3601", &[]).is_err());
        assert!(checked("max_input_vars", "99", &[]).is_err());
        assert!(checked("max_input_vars", "100000", &[]).is_ok());
        assert!(checked("error_reporting", ERROR_PRESETS[0], &[]).is_ok());
        assert!(checked("error_reporting", "E_ALL | evil", &[]).is_err());
        assert!(checked("date.timezone", "UTC", &["UTC".into()]).is_ok());
        assert!(checked("date.timezone", "invalid", &["UTC".into()]).is_err());
        assert!(checked("unknown", "1", &[]).is_err());
        for (key, valid, invalid) in [
            ("upload_max_filesize", "64M", "-1"),
            ("post_max_size", "1G", "-1"),
            ("max_execution_time", "3600", "-1"),
            ("max_input_time", "0", "3601"),
            ("max_input_vars", "100", "100001"),
            ("display_errors", "Off", "sometimes"),
            ("opcache.enable", "On", "2"),
            ("opcache.validate_timestamps", "Off", "nope"),
        ] {
            assert!(checked(key, valid, &[]).is_ok(), "{key}: {valid}");
            assert!(checked(key, invalid, &[]).is_err(), "{key}: {invalid}");
        }
        for preset in ERROR_PRESETS {
            assert!(checked("error_reporting", preset, &[]).is_ok());
        }
        assert!(checked("memory_limit", "99999999999999999999G", &[]).is_err());
        assert!(checked("date.timezone", "UTC\nextension=evil", &["UTC".into()]).is_err());
    }
    #[test]
    fn stale_hash_is_refused_before_running_php() {
        let root =
            std::env::temp_dir().join(format!("php-settings-stale-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("php")).unwrap();
        std::fs::write(root.join("php/php.ini"), b"memory_limit=128M\n").unwrap();
        assert!(prepare(&root, &SettingsChanges::default(), "stale")
            .unwrap_err()
            .to_string()
            .contains("changed"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn xdebug_preserves_encoding_and_other_zend_extensions() {
        let input=b"; caf\xe9\r\n[opcache]\r\nzend_extension=opcache\r\n[XDebug]\r\nzend_extension=xdebug\r\nxdebug.mode=develop\r\n";
        let removed = with_xdebug(input, false).unwrap();
        assert!(removed
            .windows(b"zend_extension=opcache".len())
            .any(|w| w == b"zend_extension=opcache"));
        assert!(removed
            .windows(b";zend_extension=xdebug".len())
            .any(|w| w == b";zend_extension=xdebug"));
        assert!(removed.contains(&0xe9));
        let enabled = with_xdebug(&removed, true).unwrap();
        assert!(enabled
            .windows(b"zend_extension=xdebug".len())
            .any(|w| w == b"zend_extension=xdebug"));
        assert!(!enabled.windows(2).any(|w| w == b"\n\n"));
    }
    #[test]
    fn xdebug_install_replaces_multiple_versioned_paths_and_sets_debug_defaults() {
        let input = b"[PHP]\r\nzend_extension=opcache\r\nzend_extension=\"C:\\old\\php_xdebug-3.5.3-8.2-ts-vs16-x86_64.dll\"\r\nzend_extension=xdebug\r\n[XDebug]\r\nxdebug.mode=off\r\nxdebug.client_port=9000\r\n";
        let installed = with_xdebug(input, true).unwrap();
        let text = String::from_utf8(installed.clone()).unwrap();
        let active: Vec<_> = text
            .lines()
            .filter(|line| line.starts_with("zend_extension="))
            .collect();
        assert_eq!(active, ["zend_extension=opcache", "zend_extension=xdebug"]);
        assert_eq!(
            crate::ini_edit::value(&text, "xdebug.mode")
                .unwrap()
                .as_deref(),
            Some("debug")
        );
        assert_eq!(
            crate::ini_edit::value(&text, "xdebug.client_port")
                .unwrap()
                .as_deref(),
            Some("9003")
        );
        let removed = String::from_utf8(with_xdebug(&installed, false).unwrap()).unwrap();
        assert!(removed
            .lines()
            .filter(|line| line.starts_with("zend_extension="))
            .all(|line| line == "zend_extension=opcache"));
    }

    #[test]
    #[ignore = "set PHP_SETTINGS_STOCK_ROOT to an isolated XAMPP copy"]
    fn stock_xampp_ini_keeps_duplicate_date_section_and_bytes() {
        let root = std::path::PathBuf::from(std::env::var_os("PHP_SETTINGS_STOCK_ROOT").unwrap());
        let path = root.join("php/php.ini");
        let input = std::fs::read(path).unwrap();
        let (mut text, enc) = TextEncoding::decode(&input);
        assert_eq!(
            crate::ini_edit::value(&text, "date.timezone")
                .unwrap()
                .as_deref(),
            Some("Europe/Berlin")
        );
        crate::ini_edit::put(&mut text, "date.timezone", "date", "UTC").unwrap();
        assert_eq!(
            crate::ini_edit::value(&text, "date.timezone")
                .unwrap()
                .as_deref(),
            Some("UTC")
        );
        let mut expected = input.clone();
        let start = expected
            .windows(b"date.timezone=Europe/Berlin".len())
            .position(|w| w == b"date.timezone=Europe/Berlin")
            .unwrap();
        expected.splice(
            start..start + b"date.timezone=Europe/Berlin".len(),
            b"date.timezone=UTC".iter().copied(),
        );
        assert_eq!(enc.encode(&text).unwrap(), expected);
        let view = read(&root).unwrap();
        let result = prepare(&root, &SettingsChanges::default(), &view.ini_hash).unwrap();
        assert_eq!(result.bytes, input);
        let changes = SettingsChanges {
            settings: [
                ("memory_limit", "32M"),
                ("upload_max_filesize", "64M"),
                ("post_max_size", "48M"),
                ("max_execution_time", "0"),
                ("opcache.validate_timestamps", "Off"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
            ..Default::default()
        };
        let result = prepare(&root, &changes, &view.ini_hash).unwrap();
        for warning in [
            "smaller than upload_max_filesize",
            "exceeds memory_limit",
            "no time limit",
            "until Apache restarts",
        ] {
            assert!(
                result.warnings.iter().any(|w| w.contains(warning)),
                "{warning}: {:?}",
                result.warnings
            );
        }
    }
}
