//! Lightweight display inventory. Reads installed files only: no servers,
//! command execution, database credentials, network requests or health claims.
use serde::Serialize;
use std::{
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize)]
pub struct CurrentStack {
    pub root: PathBuf,
    pub xampp: Option<String>,
    pub php: Option<String>,
    pub mariadb: Option<String>,
    pub phpmyadmin: Option<String>,
    /// FileZilla, Mercury and Tomcat if their folders exist (files only).
    pub extras: Vec<crate::extra_components::ExtraComponent>,
    /// Mailpit, when this app set it up: version, ports, whether it is
    /// running and whether Start with Windows is set up.
    pub mailpit: Option<crate::mailpit_update::summary::Summary>,
}

fn read_small(path: &Path) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(64 * 1024)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

fn bundle_version(root: &Path) -> Option<String> {
    let pattern = regex::Regex::new(
        r"(?im)^\s*#+\s*ApacheFriends\s+XAMPP\s+Version\s+(\d+\.\d+(?:\.\d+)?)\b",
    )
    .unwrap();
    ["readme_en.txt", "readme_de.txt"].iter().find_map(|name| {
        let text = read_small(&root.join(name))?;
        Some(pattern.captures(&text)?[1].to_owned())
    })
}

fn binary_version(path: &Path) -> Option<String> {
    let (major, minor, patch, _) = crate::php_update::prepare::file_version(path)?;
    Some(format!("{major}.{minor}.{patch}"))
}

/// Files and the process list only: the task scheduler isn't asked.
fn mailpit_summary(root: &Path) -> Option<crate::mailpit_update::summary::Summary> {
    let env = crate::mailpit_update::env::LiveEnv::new(root);
    crate::mailpit_update::summary::read_with(&env, root, false)
}

pub fn read(root: &Path) -> CurrentStack {
    let phpmyadmin = read_small(&root.join("phpMyAdmin/package.json"))
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| value.get("version")?.as_str().map(str::to_owned))
        .filter(|version| {
            crate::component_version::ComponentVersion::parse_release(version).is_some()
        });
    CurrentStack {
        root: root.to_owned(),
        xampp: bundle_version(root),
        php: binary_version(&root.join("php/php.exe")),
        mariadb: ["mysql/bin/mysqld.exe", "mysql/bin/mariadbd.exe"]
            .iter()
            .find_map(|name| binary_version(&root.join(name))),
        phpmyadmin,
        extras: crate::extra_components::detect(root),
        mailpit: mailpit_summary(root),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    #[ignore = "requires XAMPP_TOOLBOX_TEST_VENDOR_ROOT pointing at the read-only XAMPP 8.2.0 vendor fixture"]
    fn reads_real_vendor_binary_versions_without_executing_them() {
        let root = PathBuf::from(
            std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT")
                .expect("select the vendor fixture explicitly"),
        );
        let snapshot = read(&root);
        assert_eq!(snapshot.xampp.as_deref(), Some("8.2.0"));
        assert_eq!(snapshot.php.as_deref(), Some("8.2.0"));
        assert_eq!(snapshot.mariadb.as_deref(), Some("10.4.27"));
        assert_eq!(snapshot.phpmyadmin.as_deref(), Some("5.2.0"));
    }
    #[test]
    fn bundle_version_is_not_inferred_from_component_or_dashboard_versions() {
        let root =
            std::env::temp_dir().join(format!("current-stack-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("phpMyAdmin")).unwrap();
        std::fs::write(
            root.join("readme_en.txt"),
            "###### ApacheFriends XAMPP Version 8.2.0 ######\n + PHP 8.2.0\n + MariaDB 10.4.27",
        )
        .unwrap();
        std::fs::write(
            root.join("phpMyAdmin/package.json"),
            r#"{"version":"5.2.3"}"#,
        )
        .unwrap();
        let snapshot = read(&root);
        assert_eq!(snapshot.xampp.as_deref(), Some("8.2.0"));
        assert_eq!(snapshot.phpmyadmin.as_deref(), Some("5.2.3"));
        assert!(snapshot.php.is_none() && snapshot.mariadb.is_none());
        std::fs::remove_file(root.join("readme_en.txt")).unwrap();
        assert!(
            read(&root).xampp.is_none(),
            "must not guess the bundle version from phpMyAdmin"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
