//! Update MariaDB independently of the rest of XAMPP
//! (docs/MARIADB_ONLY_MODE_PLAN.md): read-only check, release pin/prepare,
//! production switch with rollback/finalize, tablespace repair, and the full
//! upgrade's downgrade blocker.
pub mod control;
pub mod failed_exports;
pub mod ini;
pub mod inventory;
pub mod prepare;
pub mod release;
pub(crate) mod shutdown;
pub mod support;
pub mod switch;
pub mod tablespaces;

use serde::Serialize;
use std::path::Path;

pub use crate::component_version::ComponentVersion as MariaDbVersion;

/// The installed server as `mysqld --version` describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerBanner {
    MariaDb {
        version: MariaDbVersion,
    },
    /// Oracle MySQL (XAMPP before 5.5.30). A different migration; refused.
    MySql {
        version: String,
    },
}

/// Reads `... Ver 10.4.32-MariaDB for Win64 ...` or MySQL's
/// `... Ver 8.0.33 for Win64 on x86_64 (MySQL Community Server - GPL)`.
/// Only the token after `Ver` counts, so a path containing "MariaDB" or
/// "MySQL" can't change the answer.
pub fn parse_banner(text: &str) -> Option<ServerBanner> {
    let mut words = text.split_whitespace();
    words.by_ref().find(|w| *w == "Ver")?;
    let token = words.next()?;
    if let Some((version, _)) = token.split_once("-MariaDB") {
        return MariaDbVersion::parse_release(version)
            .map(|version| ServerBanner::MariaDb { version });
    }
    let version = token.split('-').next()?;
    MariaDbVersion::parse_release(version)?;
    text.contains("MySQL").then(|| ServerBanner::MySql {
        version: version.to_owned(),
    })
}

/// The XAMPP folder: `--xampp-root`, or the detected install.
/// Absolute, so a folder typed back for confirmation can match it.
pub fn resolve_root(xampp_root: Option<&Path>) -> crate::error::Result<std::path::PathBuf> {
    Ok(std::path::absolute(
        crate::php_update::inventory::resolve_xampp_root(xampp_root)?,
    )?)
}

/// Whether `SELECT VERSION()` matches a pinned release string (not `starts_with`).
pub fn version_reported_matches_target(expected: &str, reported: &str) -> bool {
    let Some(target) = MariaDbVersion::parse_release(expected) else {
        return false;
    };
    let Some(actual) = MariaDbVersion::parse(reported.trim()) else {
        return false;
    };
    (target.major, target.minor, target.patch, target.build)
        == (actual.major, actual.minor, actual.patch, actual.build)
}

/// `mysqld --no-defaults --version` under `<root>\mysql\bin`. Starts no server
/// and reads no option file.
pub fn read_banner(root: &Path) -> Option<String> {
    read_folder_banner(&root.join("mysql"))
}

/// `read_banner` for a MariaDB folder wherever it is (its own `bin`), such as
/// a retained `mysql-previous-*` copy.
fn read_folder_banner(mysql: &Path) -> Option<String> {
    crate::platform::output_with_timeout(
        crate::platform::command(mysql.join("bin").join("mysqld.exe"))
            .args(["--no-defaults", "--version"]),
        crate::platform::PROBE_TIMEOUT,
    )
    .ok()
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

pub fn installed_version(root: &Path) -> Option<MariaDbVersion> {
    folder_version(&root.join("mysql"))
}

/// The version of the MariaDB folder `mysql` (the install's `mysql`, or a
/// retained copy next to it).
pub fn folder_version(mysql: &Path) -> Option<MariaDbVersion> {
    match parse_banner(&read_folder_banner(mysql)?)? {
        ServerBanner::MariaDb { version } => Some(version),
        ServerBanner::MySql { .. } => None,
    }
}

/// The (installed, staged) versions when the staged MariaDB is a newer
/// major.minor. The full upgrade copies `mysql\data` as it is, so its system
/// tables then need `mariadb-upgrade` (10.4, for one, moved `mysql.user` to
/// `mysql.global_priv`). Patch releases share their system tables.
pub fn series_upgrade(
    current_root: &Path,
    staged_root: &Path,
) -> Option<(MariaDbVersion, MariaDbVersion)> {
    let current = installed_version(current_root)?;
    let staged = installed_version(staged_root)?;
    is_series_upgrade(&current, &staged).then_some((current, staged))
}

pub fn is_series_upgrade(installed: &MariaDbVersion, staged: &MariaDbVersion) -> bool {
    (staged.major, staged.minor) > (installed.major, installed.minor)
}

/// `mariadb-upgrade.exe`, or `mysql_upgrade.exe` for servers that only ship
/// the old name (XAMPP's 10.4).
pub fn upgrade_tool(root: &Path) -> std::path::PathBuf {
    let bin = root.join("mysql").join("bin");
    let new = bin.join("mariadb-upgrade.exe");
    if new.is_file() {
        new
    } else {
        bin.join("mysql_upgrade.exe")
    }
}

/// Blocks the full upgrade when the staged XAMPP's MariaDB is older than the
/// installed one. The full upgrade copies `mysql\data` across, and an older
/// server can't open data a newer one has used (M0: 10.4 refuses 10.11 and
/// 11.8 data), so this is a blocker, not a warning.
pub fn downgrade_blocker(current_root: &Path, staged_root: &Path) -> Option<String> {
    let staged = installed_version(staged_root)?;
    downgrade_message(&installed_version(current_root)?, &staged)
}

pub fn downgrade_message(installed: &MariaDbVersion, staged: &MariaDbVersion) -> Option<String> {
    (staged < installed).then(|| {
        format!(
            "Full XAMPP upgrade blocked: your installed MariaDB {installed} is newer than the MariaDB \
             {staged} included in this XAMPP package. The full upgrade would replace your database \
             server with that older version, which can't safely use your upgraded database files. \
             The full upgrade doesn't automatically keep your separately updated MariaDB. \
             Return to the main menu and choose 'Update part of XAMPP' to update PHP, MariaDB or \
             phpMyAdmin individually. Each component update keeps the other components as they are."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> MariaDbVersion {
        MariaDbVersion::parse_release(s).unwrap()
    }

    #[test]
    fn only_a_newer_series_needs_the_system_table_upgrade() {
        assert!(is_series_upgrade(&v("10.1.38"), &v("10.4.32")));
        assert!(is_series_upgrade(&v("10.4.32"), &v("11.4.2")));
        assert!(!is_series_upgrade(&v("10.4.28"), &v("10.4.32")));
        assert!(!is_series_upgrade(&v("10.4.32"), &v("10.1.38")));
    }

    #[test]
    fn version_match_rejects_prefix_false_positives() {
        assert!(version_reported_matches_target(
            "10.11.1",
            "10.11.1-MariaDB"
        ));
        assert!(!version_reported_matches_target(
            "10.11.1",
            "10.11.10-MariaDB"
        ));
    }

    #[test]
    fn reads_mariadb_and_mysql_banners() {
        let xampp = r"D:\xampp\mysql\bin\mysqld.exe  Ver 10.4.32-MariaDB for Win64 on AMD64 (mariadb.org binary distribution)";
        assert_eq!(
            parse_banner(xampp),
            Some(ServerBanner::MariaDb {
                version: v("10.4.32")
            })
        );
        let logged = r"C:\x\mysqld.exe  Ver 10.1.38-MariaDB-log for Win32 on AMD64";
        assert_eq!(
            parse_banner(logged),
            Some(ServerBanner::MariaDb {
                version: v("10.1.38")
            })
        );
        let new =
            r"D:\MySQL Tools\mariadbd.exe  Ver 11.8.9-MariaDB for Win64 on AMD64 (MariaDB Server)";
        assert_eq!(
            parse_banner(new),
            Some(ServerBanner::MariaDb {
                version: v("11.8.9")
            })
        );
        let mysql = r"C:\xampp\mysql\bin\mysqld.exe  Ver 5.5.27 for Win32 on x86 (MySQL Community Server (GPL))";
        assert_eq!(
            parse_banner(mysql),
            Some(ServerBanner::MySql {
                version: "5.5.27".into()
            })
        );
        let mysql8 = r"C:\MariaDB\bin\mysqld.exe  Ver 8.0.33 for Win64 on x86_64 (MySQL Community Server - GPL)";
        assert_eq!(
            parse_banner(mysql8),
            Some(ServerBanner::MySql {
                version: "8.0.33".into()
            })
        );
    }

    #[test]
    fn rejects_unreadable_banners() {
        assert_eq!(parse_banner(""), None);
        assert_eq!(parse_banner("mysqld.exe  Ver garbage"), None);
        assert_eq!(
            parse_banner(r"C:\MariaDB\mysqld.exe  Ver 8.0.33 for Win64"),
            None,
            "neither banner"
        );
        assert_eq!(parse_banner("mysqld.exe Ver 10.4-MariaDB"), None);
    }

    #[test]
    fn only_an_older_staged_server_blocks() {
        let message = downgrade_message(&v("11.8.9"), &v("10.4.32")).unwrap();
        assert!(message.contains("Full XAMPP upgrade blocked"));
        assert!(message.contains("installed MariaDB 11.8.9"));
        assert!(message.contains("MariaDB 10.4.32 included in this XAMPP package"));
        assert!(message.contains("Update part of XAMPP"));
        assert!(downgrade_message(&v("10.4.33"), &v("10.4.32")).is_some());
        assert!(downgrade_message(&v("10.4.32"), &v("10.4.32")).is_none());
        assert!(downgrade_message(&v("10.4.11"), &v("10.4.32")).is_none());
    }
}
