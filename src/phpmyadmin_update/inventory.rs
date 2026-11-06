//! File/configuration inspection never evaluates config.inc.php. The public
//! check also uses the existing website PHP probe; credentials are not used.
use super::{config::Config, release};
use crate::component_version::{range_contains, ComponentVersion};
use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Blocker,
    Warning,
    Info,
}

#[derive(Serialize, Deserialize)]
pub struct Finding {
    pub level: Level,
    pub message: String,
}

#[derive(Serialize)]
pub struct ConfigSummary {
    pub auth_type: String,
    pub host: String,
    pub port: u16,
    pub allow_no_password: bool,
    pub blowfish_secret_bytes: usize,
    pub password_set: bool,
    pub control_password_set: bool,
    pub configuration_storage_configured: bool,
    pub temp_dir: PathBuf,
}

#[derive(Serialize)]
pub struct CheckReport {
    pub xampp_root: PathBuf,
    pub installed_version: Option<String>,
    pub website_php: Option<String>,
    pub latest_version: String,
    pub latest_php_range: String,
    pub latest_compatible_version: Option<String>,
    pub metadata_recorded: String,
    pub configuration: Option<ConfigSummary>,
    pub configuration_supported: bool,
    pub storage_checked: bool,
    pub login_checked: bool,
    pub release_files_checked: bool,
    pub findings: Vec<Finding>,
}

#[derive(Serialize)]
pub struct ComponentVersions {
    pub php: Option<String>,
    pub mariadb: Option<String>,
    pub phpmyadmin: Option<String>,
}

pub fn component_versions(xampp_root: Option<&Path>) -> Result<ComponentVersions> {
    let root = crate::php_update::inventory::resolve_xampp_root(xampp_root)?;
    let php = crate::php_update::inventory::installed_php_version(&root).map(|v| v.to_string());
    let phpmyadmin = installed_version(&root);
    let mariadb = crate::mariadb_update::installed_version(&root).map(|v| v.to_string());
    Ok(ComponentVersions {
        php,
        mariadb,
        phpmyadmin,
    })
}

pub fn check(xampp_root: Option<&Path>, work_root: &Path) -> Result<CheckReport> {
    let root = crate::php_update::inventory::resolve_xampp_root(xampp_root)?;
    crate::safety_io::separate(&root, work_root)?;
    let php = crate::php_update::inventory::run_php_check(Some(&root), work_root)?;
    inspect(&root, php.website_php.as_deref())
}

/// Pure file inspection, also usable with a previously captured website
/// version. Unknown website PHP remains a blocker, never a CLI fallback.
pub fn inspect(root: &Path, website_php: Option<&str>) -> Result<CheckReport> {
    let releases = release::list(false)?;
    let latest = &releases.releases[0];
    let version = installed_version(root);
    let php = website_php.and_then(ComponentVersion::parse);
    let compatible = releases.releases.iter().find(|r| {
        php.as_ref()
            .is_some_and(|p| range_contains(&r.php_versions, p) == Some(true))
            && version
                .as_deref()
                .and_then(ComponentVersion::parse_release)
                .is_none_or(|v| ComponentVersion::parse_release(&r.version).is_some_and(|r| r >= v))
    });
    let mut report = CheckReport {
        xampp_root: root.to_owned(),
        installed_version: version,
        website_php: website_php.map(str::to_owned),
        latest_version: latest.version.clone(),
        latest_php_range: latest.php_versions.clone(),
        latest_compatible_version: compatible.map(|r| r.version.clone()),
        metadata_recorded: releases.recorded,
        configuration: None,
        configuration_supported: false,
        storage_checked: false,
        login_checked: false,
        release_files_checked: false,
        findings: Vec::new(),
    };
    let folder = root.join("phpMyAdmin");
    if std::fs::symlink_metadata(&folder).is_ok_and(|m| m.file_type().is_symlink())
        || !crate::safety_io::path_is_strictly_nested(&folder, root)?
    {
        report.add(Level::Blocker, "phpMyAdmin must be a real folder inside this XAMPP install, without a link or junction.");
    }
    if report.installed_version.is_none() {
        report.add(
            Level::Blocker,
            "Could not read an official phpMyAdmin release version from package.json.",
        );
    }
    if folder.join(".git").exists() || !folder.join("vendor/autoload.php").is_file() {
        report.add(Level::Blocker, "A complete release installation is required; Git/Composer installations cannot be updated automatically.");
    }
    if php.is_none() {
        report.add(
            Level::Blocker,
            "Could not verify the PHP version the website runs. Start Apache and check again.",
        );
    }
    if compatible.is_none() && php.is_some() {
        report.add(Level::Warning, "No recorded phpMyAdmin release supports this website's PHP without a downgrade. An unsupported version will require a separate confirmation when preparing.");
    }
    if let Some(installed) = report
        .installed_version
        .as_deref()
        .and_then(ComponentVersion::parse_release)
    {
        if ComponentVersion::parse_release(&report.latest_version).is_some_and(|v| v > installed) {
            report.add(
                Level::Info,
                "A newer official phpMyAdmin release is available.",
            );
        }
    }
    if !has_stock_alias(root)? {
        report.add(Level::Blocker, "Expected one Alias /phpmyadmin pointing at this install's phpMyAdmin folder. Custom or duplicate aliases need manual review.");
    }
    if !backup_location_is_private(root)? {
        report.add(Level::Blocker, "Apache exposes the XAMPP root or uses dynamic filesystem aliases. Previous/failed phpMyAdmin copies could be reachable; review those mappings before an automatic update.");
    }
    let config_text = std::fs::read_to_string(folder.join("config.inc.php"));
    match config_text {
        Ok(text) => match Config::parse(&text) {
            Ok(config) => report.summarize_config(root, &config),
            Err(error) => report.add(Level::Blocker, error.to_string()),
        },
        Err(_) => report.add(
            Level::Blocker,
            "config.inc.php is missing or unreadable; no configuration values were logged.",
        ),
    }
    if let Some(message) = crate::component_swap::leftover_warning(root) {
        report.add(Level::Warning, message);
    }
    report.add(Level::Info, "Database login, configuration-storage tables, release-file integrity and phpMyAdmin page loading have not been checked. This inspection issues no database commands and changes no configuration.");
    report.configuration_supported = !report
        .findings
        .iter()
        .any(|f| matches!(f.level, Level::Blocker));
    Ok(report)
}

impl CheckReport {
    fn add(&mut self, level: Level, message: impl Into<String>) {
        self.findings.push(Finding {
            level,
            message: message.into(),
        });
    }

    fn summarize_config(&mut self, root: &Path, config: &Config) {
        for (server, key) in [
            (true, "auth_type"),
            (true, "host"),
            (true, "password"),
            (true, "user"),
            (true, "controluser"),
            (true, "controlpass"),
            (true, "pmadb"),
            (true, "socket"),
            (false, "TempDir"),
            (false, "SaveDir"),
            (false, "UploadDir"),
        ] {
            if config.value(server, key).is_some() && config.text(server, key).is_none() {
                self.add(
                    Level::Blocker,
                    format!("{key} must be a plain string; its value was not logged."),
                );
            }
        }
        if config.value(true, "AllowNoPassword").is_some()
            && config.boolean(true, "AllowNoPassword").is_none()
        {
            self.add(Level::Blocker, "AllowNoPassword must be a boolean.");
        }
        let auth = config.text(true, "auth_type").unwrap_or("cookie");
        if !matches!(auth, "config" | "cookie") {
            self.add(
                Level::Blocker,
                "Only config and cookie authentication are supported by the update mode.",
            );
        }
        let password_bytes = config.secret_bytes(true, "password").unwrap_or(0);
        let control_bytes = config.secret_bytes(true, "controlpass").unwrap_or(0);
        let blowfish = config.secret_bytes(false, "blowfish_secret").unwrap_or(0);
        if blowfish != 32 {
            self.add(Level::Warning, "The cookie secret is missing or is not 32 bytes. A replacement can be proposed in the prepared copy.");
        }
        if auth == "config"
            && config.text(true, "user").unwrap_or("root") == "root"
            && password_bytes == 0
        {
            self.add(Level::Warning, "phpMyAdmin logs in automatically as root without a password. Local-only access does not require anyone to authenticate.");
        }
        let host = config.text(true, "host").unwrap_or("localhost");
        let port = config.port().unwrap_or(3306);
        let default_port = matches!(config.value(true, "port"), Some(super::config::Literal::Text(s)) if s.is_empty());
        if config.value(true, "port").is_some()
            && !default_port
            && (config.port().is_none() || port == 0)
        {
            self.add(
                Level::Blocker,
                "The configured database port must be between 1 and 65535.",
            );
        }
        let endpoint = crate::production_endpoints::parse_mariadb_endpoint(root);
        if port != endpoint.port || config.text(true, "socket").is_some_and(|s| !s.is_empty()) {
            self.add(Level::Warning, "phpMyAdmin's port or socket differs from MariaDB's my.ini endpoint. Verify the intended server before updating.");
        }
        if !matches!(host, "localhost" | "127.0.0.1" | "::1") {
            self.add(Level::Warning, "phpMyAdmin points to a remote or named database server. Local MariaDB checks cannot verify it.");
        }
        // The update verifies phpMyAdmin at Apache's local address; one that
        // sends its pages elsewhere can't be verified (L contract).
        if config
            .text(false, "PmaAbsoluteUri")
            .is_some_and(|u| !u.trim().is_empty())
            || (config.value(false, "PmaAbsoluteUri").is_some()
                && config.text(false, "PmaAbsoluteUri").is_none())
        {
            self.add(
                Level::Blocker,
                "PmaAbsoluteUri is set, so phpMyAdmin may answer at another address than the local one the update \
                 checks. Clear it (phpMyAdmin works it out itself), then prepare again.",
            );
        }
        // The update replaces the phpMyAdmin folder (only config.inc.php is
        // carried), so export/import files kept inside it would live on only
        // in the retained copy, which finalize deletes.
        let pma = root.join("phpMyAdmin");
        for key in ["SaveDir", "UploadDir"] {
            let Some(raw) = config.text(false, key).filter(|v| !v.trim().is_empty()) else {
                continue;
            };
            let dir = if Path::new(raw).is_absolute() {
                PathBuf::from(raw)
            } else {
                pma.join(raw)
            };
            if crate::services::path_is_strictly_under_root(&dir, &pma).unwrap_or(true) {
                self.add(
                    Level::Blocker,
                    format!(
                        "{key} is inside the phpMyAdmin folder ({}). The update replaces that folder, so its files \
                         would stay only in the retained copy. Move that folder outside phpMyAdmin and point {key} \
                         at it, then prepare again.",
                        dir.display()
                    ),
                );
            }
        }
        let raw_temp = config.text(false, "TempDir").unwrap_or("tmp");
        let temp_dir = if Path::new(raw_temp).is_absolute() {
            PathBuf::from(raw_temp)
        } else {
            root.join("phpMyAdmin").join(raw_temp)
        };
        if !temp_dir.is_dir() {
            self.add(Level::Warning, "The configured temporary folder is missing. Writability must be checked when preparing; this check creates no files.");
        }
        if config
            .text(true, "controluser")
            .is_some_and(|u| !u.is_empty())
            && control_bytes == 0
        {
            self.add(Level::Warning, "The configuration-storage control user has no password. Do not add skip-name-resolve: a localhost grant may stop matching TCP connections.");
        }
        // Only known non-secret fields and secret presence/length are exposed.
        self.configuration = Some(ConfigSummary {
            auth_type: auth.into(),
            host: host.into(),
            port,
            allow_no_password: config.boolean(true, "AllowNoPassword").unwrap_or(false),
            blowfish_secret_bytes: blowfish,
            password_set: password_bytes > 0,
            control_password_set: control_bytes > 0,
            configuration_storage_configured: config
                .text(true, "pmadb")
                .is_some_and(|s| !s.is_empty()),
            temp_dir,
        });
    }
}

pub fn installed_version(root: &Path) -> Option<String> {
    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("phpMyAdmin/package.json")).ok()?).ok()?;
    let version = value.get("version")?.as_str()?;
    ComponentVersion::parse_release(version)?;
    Some(version.to_owned())
}

pub fn downgrade_warning(current: &Path, incoming: &Path) -> Option<String> {
    let installed = installed_version(current)?;
    let bundled = installed_version(incoming)?;
    if ComponentVersion::parse_release(&bundled)? >= ComponentVersion::parse_release(&installed)? {
        return None;
    }
    Some(format!("This install runs phpMyAdmin {installed}, but the staged XAMPP includes {bundled}. A full upgrade would replace it with the older release; update phpMyAdmin again afterwards or use a different archive."))
}

fn backup_location_is_private(root: &Path) -> Result<bool> {
    let root = crate::safety_io::normalized(root)?;
    let apache = root.join("apache");
    let re = regex::Regex::new(r#"(?i)^\s*(DocumentRoot|Alias|ScriptAlias)\s+(?:"([^"]*)"|(\S+))(?:\s+(?:"([^"]*)"|(\S+)))?"#).unwrap();
    let include =
        regex::Regex::new(r#"(?i)^\s*(IncludeOptional|Include)\s+(?:"([^"]+)"|(\S+))"#).unwrap();
    let server_root =
        regex::Regex::new(r#"(?i)^\s*(Define\s+SRVROOT|ServerRoot)\s+(?:"([^"]+)"|(\S+))"#)
            .unwrap();
    let mut srvroot_defined = false;
    let mut pending = vec![(apache.join("conf/httpd.conf"), false)];
    let mut seen = std::collections::BTreeSet::new();
    while let Some((path, optional)) = pending.pop() {
        if !path.exists() {
            if optional {
                continue;
            }
            return Ok(false);
        }
        if !seen.insert(crate::safety_io::normalized(&path)?) {
            continue;
        }
        if seen.len() > 64 || std::fs::symlink_metadata(&path)?.file_type().is_symlink() {
            return Ok(false);
        }
        for line in std::fs::read_to_string(&path)?
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
        {
            if let Some(cap) = server_root.captures(line) {
                let value = cap.get(2).or_else(|| cap.get(3)).unwrap().as_str();
                if !value.contains("${")
                    && crate::safety_io::normalized(Path::new(value))?
                        != crate::safety_io::normalized(&apache)?
                {
                    return Ok(false);
                }
                if cap[1].to_ascii_lowercase().starts_with("define") {
                    if value.contains("${") {
                        return Ok(false);
                    }
                    srvroot_defined = true;
                }
            }
            if line.contains("${SRVROOT}") && !srvroot_defined {
                return Ok(false);
            }
            let line = line.replace("${SRVROOT}", &apache.to_string_lossy().replace('\\', "/"));
            let lower = line.trim_start().to_ascii_lowercase();
            if [
                "aliasmatch ",
                "scriptaliasmatch ",
                "virtualdocumentroot ",
                "virtualscriptalias ",
            ]
            .iter()
            .any(|p| lower.starts_with(p))
            {
                return Ok(false);
            }
            if let Some(cap) = include.captures(&line) {
                let value = cap.get(2).or_else(|| cap.get(3)).unwrap().as_str();
                if value.contains(['*', '?']) || value.contains("${") {
                    return Ok(false);
                }
                let path = Path::new(value);
                let path = if path.is_absolute() {
                    path.to_owned()
                } else {
                    apache.join(path)
                };
                pending.push((path, cap[1].eq_ignore_ascii_case("IncludeOptional")));
            }
            if let Some(cap) = re.captures(&line) {
                let path = if cap[1].eq_ignore_ascii_case("documentroot") {
                    cap.get(2).or_else(|| cap.get(3))
                } else {
                    cap.get(4).or_else(|| cap.get(5))
                };
                if let Some(path) = path {
                    let path = Path::new(path.as_str());
                    if path.to_string_lossy().contains("${") {
                        return Ok(false);
                    }
                    let path = if path.is_absolute() {
                        path.to_owned()
                    } else {
                        root.join("apache").join(path)
                    };
                    if root.starts_with(crate::safety_io::normalized(&path)?) {
                        return Ok(false);
                    }
                }
            }
        }
    }
    Ok(true)
}

fn has_stock_alias(root: &Path) -> Result<bool> {
    let re = regex::Regex::new(
        r#"(?i)^\s*Alias\s+(?:"([^"]+)"|(\S+))\s+(?:"([^"]+)"|(\S+))\s*(?:#.*)?$"#,
    )
    .unwrap();
    let expected = crate::safety_io::normalized(&root.join("phpMyAdmin"))?;
    let mut matching = Vec::new();
    for entry in walkdir::WalkDir::new(root.join("apache/conf")) {
        let entry = entry.map_err(|_| {
            crate::MigrateError::Other("could not inspect Apache's configuration files".into())
        })?;
        if entry.path_is_symlink() {
            return Ok(false);
        }
        if !entry.file_type().is_file()
            || entry
                .path()
                .extension()
                .is_none_or(|s| !s.eq_ignore_ascii_case("conf"))
        {
            continue;
        }
        let text = std::fs::read_to_string(entry.path())?;
        for line in text.lines() {
            let Some(c) = re.captures(line) else {
                continue;
            };
            let alias = c.get(1).or_else(|| c.get(2)).unwrap().as_str();
            let target = c.get(3).or_else(|| c.get(4)).unwrap().as_str();
            let target = crate::safety_io::normalized(Path::new(target)).ok();
            if alias
                .trim_end_matches('/')
                .eq_ignore_ascii_case("/phpmyadmin")
                || target.as_ref() == Some(&expected)
            {
                matching.push(
                    alias.trim_end_matches('/') == "/phpmyadmin"
                        && target.as_ref() == Some(&expected),
                );
            }
        }
    }
    Ok(matching == [true])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn save_and_upload_folders_inside_phpmyadmin_block_the_update() {
        let root =
            std::env::temp_dir().join(format!("xampp-pma-savedir-{:016x}", rand::random::<u64>()));
        let config = |extra: &str| {
            format!("<?php $i=0; $i++; $cfg['Servers'][$i]['auth_type']='cookie'; $cfg['blowfish_secret']='0123456789abcdef0123456789abcdef';{extra}")
        };
        let blocked = |text: String| {
            let parsed = super::super::config::Config::parse(&text).unwrap();
            let mut inspection = CheckReport {
                xampp_root: root.clone(),
                installed_version: None,
                website_php: None,
                latest_version: String::new(),
                latest_php_range: String::new(),
                latest_compatible_version: None,
                metadata_recorded: String::new(),
                configuration: None,
                configuration_supported: true,
                storage_checked: false,
                login_checked: false,
                release_files_checked: false,
                findings: Vec::new(),
            };
            inspection.summarize_config(&root, &parsed);
            inspection
                .findings
                .iter()
                .filter(|f| matches!(f.level, Level::Blocker))
                .map(|f| f.message.clone())
                .collect::<Vec<_>>()
        };
        assert!(blocked(config("")).is_empty());
        assert!(
            blocked(config(" $cfg['SaveDir']='';")).is_empty(),
            "empty means off"
        );
        let outside = std::env::temp_dir()
            .join("pma-exports")
            .display()
            .to_string()
            .replace('\\', "/");
        assert!(blocked(config(&format!(" $cfg['SaveDir']='{outside}';"))).is_empty());
        assert!(blocked(config(
            " $cfg['PmaAbsoluteUri']='https://pma.example.com/';"
        ))
        .iter()
        .any(|m| m.contains("PmaAbsoluteUri")));
        assert!(
            blocked(config(" $cfg['PmaAbsoluteUri']='';")).is_empty(),
            "empty means unset"
        );
        for value in [
            "tmp/save",
            "./upload",
            &format!(
                "{}/phpMyAdmin/tmp",
                root.display().to_string().replace('\\', "/")
            ),
        ] {
            let found = blocked(config(&format!(" $cfg['UploadDir']='{value}';")));
            assert!(
                found
                    .iter()
                    .any(|m| m.contains("UploadDir is inside the phpMyAdmin folder")),
                "{value}: {found:?}"
            );
        }
    }

    #[test]
    fn inspection_redacts_secrets_and_accepts_the_default_empty_port() {
        let root =
            std::env::temp_dir().join(format!("xampp-pma-check-{:016x}", rand::random::<u64>()));
        for dir in ["phpMyAdmin/vendor", "phpMyAdmin/tmp", "apache/conf/extra"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(
            root.join("phpMyAdmin/package.json"),
            br#"{"version":"5.2.1"}"#,
        )
        .unwrap();
        std::fs::write(root.join("phpMyAdmin/vendor/autoload.php"), "<?php").unwrap();
        std::fs::write(root.join("phpMyAdmin/config.inc.php"), "<?php $i=0; $i++; $cfg['Servers'][$i]['auth_type']='cookie'; $cfg['Servers'][$i]['port']=''; $cfg['Servers'][$i]['password']='TOP_SECRET_PASSWORD'; $cfg['blowfish_secret']='TOP_SECRET_COOKIE';").unwrap();
        let conf = root.join("apache/conf/extra/httpd-xampp.conf");
        let alias = format!(
            "Alias /phpmyadmin \"{}/phpMyAdmin/\"\n",
            root.to_string_lossy().replace('\\', "/")
        );
        std::fs::write(&conf, &alias).unwrap();
        std::fs::write(
            root.join("apache/conf/httpd.conf"),
            "Include conf/extra/httpd-xampp.conf\n",
        )
        .unwrap();
        let report = inspect(&root, Some("8.2.12")).unwrap();
        assert!(report.configuration_supported);
        assert!(report.configuration.as_ref().unwrap().password_set);
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("TOP_SECRET"));
        std::fs::create_dir_all(root.join("apache/conf/original")).unwrap();
        std::fs::write(
            root.join("apache/conf/original/httpd.conf"),
            format!(
                "DocumentRoot \"{}\"\nAliasMatch .* \"{}\"",
                root.display(),
                root.display()
            ),
        )
        .unwrap();
        assert!(
            inspect(&root, Some("8.2.12"))
                .unwrap()
                .configuration_supported,
            "unloaded original templates must not become active path mappings"
        );
        std::fs::write(
            root.join("apache/conf/httpd.conf"),
            format!(
                "Include conf/extra/httpd-xampp.conf\nDocumentRoot \"{}\"\n",
                root.display()
            ),
        )
        .unwrap();
        assert!(
            !inspect(&root, Some("8.2.12"))
                .unwrap()
                .configuration_supported
        );
        std::fs::write(
            root.join("apache/conf/httpd.conf"),
            "Include conf/extra/httpd-xampp.conf\n",
        )
        .unwrap();
        let incoming = root.join("incoming-fixture");
        std::fs::create_dir_all(incoming.join("phpMyAdmin")).unwrap();
        std::fs::write(
            incoming.join("phpMyAdmin/package.json"),
            r#"{"version":"5.2.0"}"#,
        )
        .unwrap();
        assert!(downgrade_warning(&root, &incoming).is_some());
        std::fs::write(
            incoming.join("phpMyAdmin/package.json"),
            r#"{"version":"5.2.3"}"#,
        )
        .unwrap();
        assert!(downgrade_warning(&root, &incoming).is_none());
        assert!(inspect(&root, None)
            .unwrap()
            .findings
            .iter()
            .any(|f| matches!(f.level, Level::Blocker)));
        std::fs::write(conf, alias.repeat(2)).unwrap();
        assert!(
            !inspect(&root, Some("8.2.12"))
                .unwrap()
                .configuration_supported
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
