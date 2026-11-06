//! What the promoted tree's configs will lose or change compared to the
//! live install. The preview gets the new version's vendor configs (rooted
//! at production) plus production's vhosts and phpMyAdmin config; anything else production
//! customized is not carried over, so it's reported for review instead.
//! That includes content outside htdocs and `mysql\data`: top-level folders
//! and files only production has, and extensions or modules only its PHP and
//! Apache have. After the swap they exist only in the rollback folder.
//!
//! [`production_fingerprint`] records what the preview was built from, so a
//! later change to production (a config edit, a PHP update, a local domain)
//! is refused before downtime instead of silently dropped.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::error::Result;

/// Production files copied into the preview unchanged.
pub const CARRIED_OVER: &[&str] = &[
    "apache\\conf\\extra\\httpd-vhosts.conf",
    "phpMyAdmin\\config.inc.php",
];

const INI_FILES: &[&str] = &["php\\php.ini", "mysql\\bin\\my.ini"];
const APACHE_CONF_DIR: &str = "apache\\conf";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChangedSetting {
    pub setting: String,
    pub current: String,
    pub new: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct FileDifferences {
    pub file: String,
    /// In the live install but not the new tree: not carried over.
    pub only_in_current: Vec<String>,
    /// New defaults the live install didn't have.
    pub only_in_new: Vec<String>,
    pub changed: Vec<ChangedSetting>,
}

impl FileDifferences {
    fn is_empty(&self) -> bool {
        self.only_in_current.is_empty() && self.only_in_new.is_empty() && self.changed.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConfigDifferences {
    pub carried_over: Vec<String>,
    /// Files under apache/conf that only the live install has (custom
    /// certificates, extra confs): left behind by the promote.
    pub files_only_in_current: Vec<String>,
    pub files: Vec<FileDifferences>,
    /// Content outside htdocs and the data folder that only the live install
    /// has: top-level entries (`projects/`, `sendmail/`), PHP extensions and
    /// Apache modules. Left behind in the rollback folder by the promote.
    #[serde(default)]
    pub content_only_in_current: Vec<String>,
    /// Production configs that couldn't be compared (unreadable, or not
    /// UTF-8): what they set is unknown, so it can't be said that nothing
    /// in them is lost.
    #[serde(default)]
    pub files_not_compared: Vec<String>,
}

impl ConfigDifferences {
    pub fn not_carried_over_count(&self) -> usize {
        self.files_only_in_current.len()
            + self.content_only_in_current.len()
            + self.files_not_compared.len()
            + self
                .files
                .iter()
                .map(|f| f.only_in_current.len() + f.changed.len())
                .sum::<usize>()
    }

    pub fn summary(&self) -> String {
        let changed: usize = self.files.iter().map(|f| f.changed.len()).sum();
        let lost: usize = self.files.iter().map(|f| f.only_in_current.len()).sum();
        let added: usize = self.files.iter().map(|f| f.only_in_new.len()).sum();
        let uncompared = if self.files_not_compared.is_empty() {
            String::new()
        } else {
            format!(
                "; COULDN'T COMPARE (check them by hand): {}",
                self.files_not_compared.join(", ")
            )
        };
        let content = if self.content_only_in_current.is_empty() {
            uncompared
        } else {
            format!(
                "; NOT carried over and left only in the rollback folder: {}{uncompared}",
                self.content_only_in_current.join(", ")
            )
        };
        format!(
            "{} carried over; {lost} setting(s) only in the current install, {changed} changed, \
             {added} new default(s); {} file(s) under apache/conf not carried over{content}",
            self.carried_over.join(", "),
            self.files_only_in_current.len()
        )
    }
}

/// Copies `CARRIED_OVER` files from production into the preview.
pub fn carry_over(production_root: &Path, preview_root: &Path) -> Result<Vec<String>> {
    let mut copied = Vec::new();
    for rel in CARRIED_OVER {
        let from = production_root.join(rel);
        if !from.is_file() {
            continue;
        }
        let to = preview_root.join(rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&from, &to)?;
        copied.push(rel.replace('\\', "/"));
    }
    Ok(copied)
}

pub fn compare(production_root: &Path, preview_root: &Path) -> ConfigDifferences {
    let normalize = |text: &str| {
        crate::path_rewrite::rewrite_known_roots(text, Some(production_root), "{XAMPP}").0
    };
    let not_compared = std::cell::RefCell::new(Vec::<String>::new());
    // A production config that exists but can't be read as UTF-8 text is
    // listed, never silently skipped.
    let read = |root: &Path, rel: &str| match std::fs::read_to_string(root.join(rel)) {
        Ok(text) => Some(normalize(&text)),
        Err(e) => {
            if root == production_root && e.kind() != std::io::ErrorKind::NotFound {
                not_compared
                    .borrow_mut()
                    .push(format!("{} ({e})", rel.replace('\\', "/")));
            }
            None
        }
    };

    let mut files = Vec::new();
    for rel in INI_FILES {
        if let (Some(cur), Some(new)) = (read(production_root, rel), read(preview_root, rel)) {
            let diff = diff_ini(rel, &cur, &new);
            if !diff.is_empty() {
                files.push(diff);
            }
        }
    }

    let mut files_only_in_current = Vec::new();
    let current_confs = relative_files(&production_root.join(APACHE_CONF_DIR));
    let new_confs = relative_files(&preview_root.join(APACHE_CONF_DIR));
    for rel in &current_confs {
        let full_rel = format!("{APACHE_CONF_DIR}\\{rel}");
        if !new_confs.contains(rel) {
            files_only_in_current.push(full_rel.replace('\\', "/"));
            continue;
        }
        let is_conf = rel.to_ascii_lowercase().ends_with(".conf");
        let carried = CARRIED_OVER
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&full_rel));
        if !is_conf || carried {
            continue;
        }
        if let (Some(cur), Some(new)) = (
            read(production_root, &full_rel),
            read(preview_root, &full_rel),
        ) {
            let diff = diff_directives(&full_rel, &cur, &new);
            if !diff.is_empty() {
                files.push(diff);
            }
        }
    }

    ConfigDifferences {
        carried_over: CARRIED_OVER.iter().map(|c| c.replace('\\', "/")).collect(),
        files_only_in_current,
        files,
        content_only_in_current: content_only_in(production_root, preview_root),
        files_not_compared: not_compared.into_inner(),
    }
}

/// Top-level entries the promote doesn't carry and the preview doesn't have,
/// and files under `php\ext` / `apache\modules` only production has.
/// `htdocs` (resynced) and the data folder (snapshot) are carried; this
/// tool's own leftovers aren't content.
fn content_only_in(production_root: &Path, preview_root: &Path) -> Vec<String> {
    const OWN_PREFIXES: &[&str] = &[
        "php-previous-",
        "php-failed-",
        "php-incoming-",
        "mysql-previous-",
        "mysql-failed-",
        "mysql-incoming-",
        "phpmyadmin-previous-",
        "phpmyadmin-failed-",
        "phpmyadmin-incoming-",
        crate::component_swap::DELETING_PREFIX,
    ];
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(production_root) {
        let mut names: Vec<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for name in names {
            let lower = name.to_ascii_lowercase();
            if lower == "htdocs" || OWN_PREFIXES.iter().any(|p| lower.starts_with(p)) {
                continue;
            }
            if !preview_root.join(&name).exists() {
                let dir = production_root.join(&name).is_dir();
                out.push(if dir { format!("{name}/") } else { name });
            }
        }
    }
    for dir in ["php\\ext", "apache\\modules"] {
        let new = relative_files(&preview_root.join(dir));
        for rel in relative_files(&production_root.join(dir)) {
            if !new.iter().any(|n| n.eq_ignore_ascii_case(&rel)) {
                out.push(format!(
                    "{}/{}",
                    dir.replace('\\', "/"),
                    rel.replace('\\', "/")
                ));
            }
        }
    }
    out
}

/// What the preview took from production, by path relative to the install:
/// a SHA-256 or `absent`. Covers the configs it rewrites or carries, this
/// tool's HTTPS and local-domain files, and each component's program (a PHP,
/// MariaDB or phpMyAdmin update changes it). An unreadable file is an error.
pub fn production_fingerprint(production_root: &Path) -> Result<BTreeMap<String, String>> {
    let mut paths: BTreeSet<String> = BTreeSet::new();
    paths.extend(CARRIED_OVER.iter().map(|p| p.to_string()));
    paths.extend(crate::isolate::CONFIG_FILES.iter().map(|p| p.to_string()));
    paths.extend(INI_FILES.iter().map(|p| p.to_string()));
    for rel in crate::local_https::apache_conf::SSL_CONFIGS {
        paths.insert(format!("{APACHE_CONF_DIR}\\{}", rel.replace('/', "\\")));
    }
    paths.insert(format!(
        "{APACHE_CONF_DIR}\\{}",
        crate::local_sites::conf::SITES_CONF.replace('/', "\\")
    ));
    for path in crate::local_https::production_apply_paths(production_root) {
        if let Ok(rel) = path.strip_prefix(production_root) {
            paths.insert(rel.to_string_lossy().replace('/', "\\"));
        }
    }
    paths.extend(
        [
            "php\\php.exe",
            "mysql\\bin\\mysqld.exe",
            "phpMyAdmin\\libraries\\classes\\Version.php",
            "phpMyAdmin\\src\\Version.php",
        ]
        .map(str::to_string),
    );
    let mut out = BTreeMap::new();
    for rel in paths {
        let path = production_root.join(&rel);
        let value = match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => crate::hash::sha256_file(&path)?,
            Ok(_) => "not a file".to_string(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "absent".to_string(),
            Err(e) => {
                return Err(crate::error::MigrateError::GateBlocked(format!(
                    "{} can't be read to check it against the preview ({e})",
                    path.display()
                )))
            }
        };
        out.insert(rel.replace('\\', "/"), value);
    }
    Ok(out)
}

/// Paths whose content differs from `recorded` (or that `recorded` lacks).
pub fn production_drift(
    production_root: &Path,
    recorded: &BTreeMap<String, String>,
) -> Result<Vec<String>> {
    let now = production_fingerprint(production_root)?;
    Ok(now
        .iter()
        .filter(|(rel, value)| recorded.get(*rel) != Some(value))
        .map(|(rel, _)| rel.clone())
        .collect())
}

fn relative_files(dir: &Path) -> BTreeSet<String> {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| {
            e.path()
                .strip_prefix(dir)
                .ok()
                .map(|p| p.to_string_lossy().to_string())
        })
        .collect()
}

/// Active `key = value` lines per `[section]`. Repeated keys (php.ini's
/// `extension=`) keep every value.
fn parse_ini(text: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let (key, value) = match line.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (line, ""),
        };
        let value = value.trim_matches('"').to_string();
        out.entry(format!("[{section}] {}", key.to_ascii_lowercase()))
            .or_default()
            .insert(value);
    }
    out
}

fn diff_ini(rel: &str, current: &str, new: &str) -> FileDifferences {
    let cur = parse_ini(current);
    let new = parse_ini(new);
    let show = |vals: &BTreeSet<String>| vals.iter().cloned().collect::<Vec<_>>().join(", ");
    let mut diff = FileDifferences {
        file: rel.replace('\\', "/"),
        ..Default::default()
    };
    for (key, cur_vals) in &cur {
        match new.get(key) {
            None => diff
                .only_in_current
                .push(format!("{key} = {}", show(cur_vals))),
            Some(new_vals) if new_vals != cur_vals => {
                if cur_vals.len() > 1 || new_vals.len() > 1 {
                    // Multi-valued (e.g. extension=): report entries, not one blob.
                    for v in cur_vals.difference(new_vals) {
                        diff.only_in_current.push(format!("{key} = {v}"));
                    }
                    for v in new_vals.difference(cur_vals) {
                        diff.only_in_new.push(format!("{key} = {v}"));
                    }
                } else {
                    diff.changed.push(ChangedSetting {
                        setting: key.clone(),
                        current: show(cur_vals),
                        new: show(new_vals),
                    });
                }
            }
            _ => {}
        }
    }
    for (key, new_vals) in &new {
        if !cur.contains_key(key) {
            diff.only_in_new.push(format!("{key} = {}", show(new_vals)));
        }
    }
    diff
}

/// Apache configs as a set of active directive lines (whitespace
/// collapsed, order ignored).
fn directive_lines(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

fn diff_directives(rel: &str, current: &str, new: &str) -> FileDifferences {
    let cur = directive_lines(current);
    let new = directive_lines(new);
    FileDifferences {
        file: rel.replace('\\', "/"),
        only_in_current: cur.difference(&new).cloned().collect(),
        only_in_new: new.difference(&cur).cloned().collect(),
        changed: Vec::new(),
    }
}

pub fn save(diff: &ConfigDifferences, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(diff)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-toolbox-cfgdiff-{tag}-{nanos}"))
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn ini_diff_separates_lost_changed_and_new_settings() {
        let current = "[PHP]\r\nmemory_limit=512M\r\nupload_max_filesize = 64M\r\nextension=gd\r\nextension=intl\r\n; comment=1\r\n";
        let new = "[PHP]\r\nmemory_limit = 128M\r\nextension=gd\r\nextension=zip\r\nzend.exception_ignore_args = On\r\n";
        let d = diff_ini("php\\php.ini", current, new);
        assert_eq!(d.file, "php/php.ini");
        assert_eq!(
            d.changed,
            vec![ChangedSetting {
                setting: "[php] memory_limit".into(),
                current: "512M".into(),
                new: "128M".into()
            }]
        );
        assert!(d
            .only_in_current
            .contains(&"[php] upload_max_filesize = 64M".to_string()));
        assert!(d
            .only_in_current
            .contains(&"[php] extension = intl".to_string()));
        assert!(d.only_in_new.contains(&"[php] extension = zip".to_string()));
        assert!(d
            .only_in_new
            .contains(&"[php] zend.exception_ignore_args = On".to_string()));
        assert!(!d.only_in_current.iter().any(|s| s.contains("comment")));
    }

    #[test]
    fn same_settings_with_different_paths_and_spacing_are_not_differences() {
        let prod = temp_root("same");
        let preview = temp_root("same-preview");
        let prod_fwd = prod.to_string_lossy().replace('\\', "/");
        // Production references its own root; the preview was rewritten to
        // the same root (see production_config), so both normalize equally.
        write(
            &prod,
            "mysql\\bin\\my.ini",
            &format!("[mysqld]\r\ndatadir = \"{prod_fwd}/mysql/data\"\r\n"),
        );
        write(
            &preview,
            "mysql\\bin\\my.ini",
            &format!("[mysqld]\r\ndatadir=\"{prod_fwd}/mysql/data\"\r\n"),
        );
        write(
            &prod,
            "apache\\conf\\httpd.conf",
            "Listen 80\r\nServerName   localhost:80\r\n",
        );
        write(
            &preview,
            "apache\\conf\\httpd.conf",
            "Listen 80\r\nServerName localhost:80\r\n",
        );
        let d = compare(&prod, &preview);
        assert!(d.files.is_empty(), "{:?}", d.files);
        assert!(d.files_only_in_current.is_empty());
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn reports_custom_apache_files_and_directives_but_not_carried_vhosts() {
        let prod = temp_root("apache");
        let preview = temp_root("apache-preview");
        write(
            &prod,
            "apache\\conf\\httpd.conf",
            "Listen 80\r\nLoadModule rewrite_module modules/mod_rewrite.so\r\n",
        );
        write(
            &preview,
            "apache\\conf\\httpd.conf",
            "Listen 80\r\n#LoadModule rewrite_module modules/mod_rewrite.so\r\n",
        );
        write(&prod, "apache\\conf\\ssl.crt\\mysite.crt", "cert");
        write(
            &prod,
            "apache\\conf\\extra\\httpd-vhosts.conf",
            "<VirtualHost *:80>\r\n</VirtualHost>\r\n",
        );
        write(
            &preview,
            "apache\\conf\\extra\\httpd-vhosts.conf",
            "# stock\r\n",
        );

        let d = compare(&prod, &preview);
        assert_eq!(
            d.files_only_in_current,
            vec!["apache/conf/ssl.crt/mysite.crt".to_string()]
        );
        let httpd = d
            .files
            .iter()
            .find(|f| f.file == "apache/conf/httpd.conf")
            .unwrap();
        assert_eq!(
            httpd.only_in_current,
            vec!["LoadModule rewrite_module modules/mod_rewrite.so".to_string()]
        );
        assert!(
            !d.files
                .iter()
                .any(|f| f.file.ends_with("httpd-vhosts.conf")),
            "carried over, so not reported"
        );
        assert_eq!(d.not_carried_over_count(), 2);
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn content_only_production_has_is_reported_not_silently_left_behind() {
        let prod = temp_root("content-prod");
        let preview = temp_root("content-preview");
        for root in [&prod, &preview] {
            for dir in ["htdocs", "php/ext", "apache/modules", "mysql/bin", "tmp"] {
                std::fs::create_dir_all(root.join(dir)).unwrap();
            }
            write(root, "php/ext/php_mysqli.dll", "x");
        }
        std::fs::create_dir_all(prod.join("projects/shop")).unwrap();
        std::fs::create_dir_all(prod.join("php-previous-1a2b")).unwrap();
        write(&prod, "php/ext/php_xdebug.dll", "x");
        write(&prod, "apache/modules/mod_custom.so", "x");
        write(&prod, "htdocs/only-in-prod.php", "x");
        let diff = compare(&prod, &preview);
        assert_eq!(
            diff.content_only_in_current,
            [
                "projects/",
                "php/ext/php_xdebug.dll",
                "apache/modules/mod_custom.so"
            ]
        );
        assert!(diff.summary().contains("projects/"), "{}", diff.summary());
        assert!(diff.not_carried_over_count() >= 3);
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn a_config_that_isnt_utf8_is_listed_not_skipped() {
        let prod = temp_root("ansi-prod");
        let preview = temp_root("ansi-preview");
        std::fs::create_dir_all(prod.join("php")).unwrap();
        std::fs::write(
            prod.join("php/php.ini"),
            b"; D\xe9veloppement\nextension=xdebug\n",
        )
        .unwrap();
        write(&preview, "php/php.ini", "memory_limit=128M\n");
        let diff = compare(&prod, &preview);
        assert!(
            diff.files_not_compared
                .iter()
                .any(|f| f.starts_with("php/php.ini")),
            "{:?}",
            diff.files_not_compared
        );
        assert!(
            diff.summary().contains("COULDN'T COMPARE"),
            "{}",
            diff.summary()
        );
        assert!(diff.not_carried_over_count() >= 1);
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn a_change_to_production_after_the_preview_is_detected() {
        let prod = temp_root("drift-prod");
        write(
            &prod,
            "apache/conf/extra/httpd-vhosts.conf",
            "<VirtualHost *:80>\n</VirtualHost>\n",
        );
        write(&prod, "php/php.ini", "memory_limit=128M\n");
        let recorded = production_fingerprint(&prod).unwrap();
        assert!(production_drift(&prod, &recorded).unwrap().is_empty());
        write(
            &prod,
            "apache/conf/extra/httpd-vhosts.conf",
            "<VirtualHost *:80>\nServerName shop.test\n</VirtualHost>\n",
        );
        write(&prod, "php/php.exe", "updated PHP");
        assert_eq!(
            production_drift(&prod, &recorded).unwrap(),
            ["apache/conf/extra/httpd-vhosts.conf", "php/php.exe"]
        );
        let _ = std::fs::remove_dir_all(&prod);
    }

    #[test]
    fn carry_over_copies_production_vhosts_into_the_preview() {
        let prod = temp_root("carry");
        let preview = temp_root("carry-preview");
        write(
            &prod,
            "apache\\conf\\extra\\httpd-vhosts.conf",
            "<VirtualHost *:80>\r\nServerName shop.test\r\n</VirtualHost>\r\n",
        );
        write(
            &preview,
            "apache\\conf\\extra\\httpd-vhosts.conf",
            "# stock\r\n",
        );
        let copied = carry_over(&prod, &preview).unwrap();
        assert_eq!(
            copied,
            vec!["apache/conf/extra/httpd-vhosts.conf".to_string()]
        );
        let text = std::fs::read_to_string(preview.join("apache\\conf\\extra\\httpd-vhosts.conf"))
            .unwrap();
        assert!(text.contains("shop.test"));
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }
}
