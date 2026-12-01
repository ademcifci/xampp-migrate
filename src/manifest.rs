use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::discover::XamppInstall;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceLayout {
    pub work_root: PathBuf,
    pub backups: PathBuf,
    pub reports: PathBuf,
    pub staged: PathBuf,
}

impl WorkspaceLayout {
    pub fn new(work_root: PathBuf) -> Self {
        Self {
            backups: work_root.join("backups"),
            reports: work_root.join("reports"),
            staged: work_root.join("staged"),
            work_root,
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [&self.work_root, &self.backups, &self.reports, &self.staged] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

/// Plain-text restore steps written into every backup folder.
pub const RESTORE_GUIDE_FILE: &str = "HOW-TO-RESTORE.txt";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseExportRecord {
    pub name: String,
    pub sql_file: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub success: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCopySummary {
    pub tool: String,
    pub exit_code: i32,
    pub log_path: PathBuf,
    pub dirs_copied: Option<u64>,
    pub files_copied: Option<u64>,
    pub files_skipped: Option<u64>,
    pub files_failed: Option<u64>,
    /// Links inside htdocs to another htdocs folder: not copied (their
    /// content is, through the real path), so recorded here to make again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub htdocs_links: Vec<crate::htdocs_links::HtdocsLink>,
}

/// Which databases a backup set out to export.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupScope {
    /// Written before the scope was recorded. Those backups left out
    /// `mysql` (accounts and grants), `phpmyadmin` and `test`.
    #[default]
    Unrecorded,
    /// Every database the server listed except `information_schema`,
    /// `performance_schema` and `sys`, which the server rebuilds itself.
    AllDatabases,
    /// Only the databases named, or all but those excluded.
    SelectedDatabases,
    /// Every database except a short, explicitly-confirmed list of
    /// databases known to be corrupt beyond this tool's repair (mysqldump
    /// fails on them regardless of retries). Set only by the cutover
    /// wizard's `HandleCorruptDatabases` step after the operator reviewed
    /// and confirmed each exclusion; never by `exclude_databases` alone
    /// (see `BackupOptions::confirmed_corrupt_exclusions`). Counts as a
    /// full-install backup for cutover/promote purposes, same as
    /// `AllDatabases` — the exclusions are recorded in
    /// `BackupManifest::excluded_databases` so they stay visible.
    FullExceptConfirmedCorrupt,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    pub schema_version: u32,
    pub created_at: DateTime<Utc>,
    pub xampp_root: PathBuf,
    pub install_snapshot: XamppInstall,
    pub databases: Vec<DatabaseExportRecord>,
    pub excluded_databases: Vec<String>,
    pub file_copy: Option<FileCopySummary>,
    pub notes: Vec<String>,
    #[serde(default)]
    pub scope: BackupScope,
}

impl BackupManifest {
    pub const SCHEMA_VERSION: u32 = 2;

    pub fn path_in(backup_dir: &Path) -> PathBuf {
        backup_dir.join("backup-manifest.json")
    }

    pub fn failures_path(backup_dir: &Path) -> PathBuf {
        backup_dir.join("database-failures.json")
    }

    pub fn save(&self, backup_dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(backup_dir)?;
        let json = serde_json::to_string_pretty(self)?;
        // Atomic: a crash mid-write must not leave a truncated manifest that
        // makes a good backup unusable.
        crate::safety_io::atomic_write(&Self::path_in(backup_dir), json.as_bytes())?;
        let failures = self
            .databases
            .iter()
            .filter(|d| !d.success)
            .collect::<Vec<_>>();
        let fail_json = serde_json::to_string_pretty(&failures)?;
        crate::safety_io::atomic_write(&Self::failures_path(backup_dir), fail_json.as_bytes())?;
        // Written with every manifest, so the steps always match what the
        // backup holds. The app has no restore command, and the installed
        // app ships no other documentation, so this is where a person
        // looking at the backup folder finds out what to do with it.
        let port = crate::production_endpoints::parse_mariadb_endpoint(&self.xampp_root).port;
        crate::safety_io::atomic_write(
            &Self::restore_guide_path(backup_dir),
            self.restore_guide(port).as_bytes(),
        )?;
        Ok(())
    }

    pub fn restore_guide_path(backup_dir: &Path) -> PathBuf {
        backup_dir.join(RESTORE_GUIDE_FILE)
    }

    /// Plain-text restore steps for this backup (CRLF, for Notepad), with
    /// its own folder, MariaDB version, port and file-to-database table.
    pub fn restore_guide(&self, port: u16) -> String {
        let root = self.xampp_root.display();
        let mysql = format!(r#""{root}\mysql\bin\mysql.exe""#);
        let version = self
            .install_snapshot
            .mysql
            .as_ref()
            .map(|c| c.version_hint.trim())
            .filter(|v| !v.is_empty())
            .unwrap_or("not recorded (check mysql\\bin\\mysqld.exe --version on the old install)");
        let holds = match self.scope {
            BackupScope::AllDatabases => {
                "every database except information_schema, performance_schema and sys"
            }
            BackupScope::FullExceptConfirmedCorrupt => {
                "every database except information_schema, performance_schema, sys and the damaged ones listed at the end"
            }
            BackupScope::SelectedDatabases => "only the databases listed below (not a full backup)",
            BackupScope::Unrecorded => {
                "the databases listed below (an older backup: accounts and grants weren't included)"
            }
        };
        // The dumps are written with --hex-blob, so a row with a large binary
        // value becomes one INSERT twice its size. Stock XAMPP's my.ini allows
        // 1 MB packets; the client's own limit is raised on its command line.
        let client =
            format!("{mysql} --protocol=tcp --port={port} -u root -p --max-allowed-packet=1G");
        let mut lines: Vec<String> = vec![
            "How to restore this XAMPP Toolbox backup".into(),
            "=========================================".into(),
            String::new(),
            format!(
                "Made:          {}",
                self.created_at.format("%Y-%m-%d %H:%M UTC")
            ),
            format!("XAMPP folder:  {root}"),
            format!("MariaDB:       {version}"),
            format!("Database port: {port}"),
            format!("Databases:     {holds}"),
            format!(
                "Files:         {}",
                if self.file_copy.is_some() {
                    "a copy of the XAMPP folder without mysql\\data, in the files folder"
                } else {
                    "not included"
                }
            ),
            String::new(),
            "XAMPP Toolbox has no \"restore from backup\" command. Follow these steps by hand."
                .into(),
            "If you can, practise on a spare copy of XAMPP first.".into(),
            String::new(),
            "Before you start".into(),
            "----------------".into(),
            "- Your databases (step 1) can go into the same MariaDB version this backup came"
                .into(),
            "  from (above) or a newer one. Only the accounts (step 2) need the same version."
                .into(),
            "- MariaDB must be running. Stop Apache in the XAMPP Control Panel, so your sites"
                .into(),
            "  don't write while you restore.".into(),
            "- Restoring a database replaces the tables in this backup with their backed-up".into(),
            "  contents. Anything written to them since is lost. Tables created after the".into(),
            "  backup (by a plugin installed since, say) are left as they are. To get a".into(),
            "  database exactly as it was, drop it first (DROP DATABASE name;), then restore."
                .into(),
            "  If in doubt, make a fresh backup first.".into(),
            String::new(),
            "1. Your databases".into(),
            "-----------------".into(),
            "Open Command Prompt (not PowerShell) in this folder, the one holding this file."
                .into(),
            "For each database you want back, run the line shown for it. At the password".into(),
            "prompt, type MariaDB's root password, or just press Enter if root has none".into(),
            "(XAMPP's default).".into(),
            String::new(),
            "First, once, let the server accept large rows. Binary data (images or files".into(),
            "stored in a table) is written as hex, so one row can exceed XAMPP's default".into(),
            "1 MB limit, and the import would stop half-way with \"Got a packet bigger than".into(),
            "'max_allowed_packet'\" or \"MySQL server has gone away\". This lasts until MariaDB"
                .into(),
            "restarts; run it again if you restart it before you finish:".into(),
            String::new(),
            format!("  {client} -e \"SET GLOBAL max_allowed_packet=1073741824;\""),
            String::new(),
            "Then, for each database:".into(),
            String::new(),
        ];
        let restorable: Vec<&DatabaseExportRecord> = self
            .databases
            .iter()
            .filter(|d| d.success && !d.name.eq_ignore_ascii_case("mysql"))
            .collect();
        if restorable.is_empty() {
            lines.push(
                "This backup holds no database exports apart from accounts and grants.".into(),
            );
        }
        for d in &restorable {
            lines.push(format!("{}:", d.name));
            lines.push(format!(
                "  {client} < \"{}\"",
                d.sql_file.display().to_string().replace('/', "\\")
            ));
        }
        lines.extend([
            String::new(),
            "2. Accounts and passwords (the mysql database)".into(),
            "----------------------------------------------".into(),
        ]);
        match self
            .databases
            .iter()
            .find(|d| d.success && d.name.eq_ignore_ascii_case("mysql"))
        {
            Some(d) => lines.extend([
                "Skip this unless you need the accounts back. Import it only into the same".into(),
                "MariaDB series it came from (the version above). On another version it can".into(),
                "damage the system tables: recreate the accounts by hand instead.".into(),
                String::new(),
                format!(
                    "  {client} < \"{}\"",
                    d.sql_file.display().to_string().replace('/', "\\")
                ),
                format!("  {client} -e \"FLUSH PRIVILEGES;\""),
            ]),
            None => lines
                .push("Not in this backup. Recreate any accounts your sites use by hand.".into()),
        }
        lines.extend([String::new(), "3. Files".into(), "--------".into()]);
        lines.extend(
            self.notes
                .iter()
                .filter(|note| note.starts_with("Kept PHP versions:"))
                .cloned(),
        );
        if let Some(copy) = &self.file_copy {
            lines.extend([
                "The files folder is a copy of your XAMPP folder, without mysql\\data. Copy back"
                    .into(),
                "only what you need, such as a site from files\\htdocs or a config from".into(),
                "files\\apache\\conf. Don't copy the whole folder over a working XAMPP.".into(),
            ]);
            if !copy.htdocs_links.is_empty() {
                lines.extend([
                    String::new(),
                    "Links in htdocs (such as npm workspace links) aren't in the copy: what they"
                        .into(),
                    "point to is, as a normal folder. After copying a site back, make its links"
                        .into(),
                    "again from Command Prompt (only the ones inside the site you restored):"
                        .into(),
                    String::new(),
                ]);
                for link in &copy.htdocs_links {
                    lines.push(format!(
                        "  {}",
                        crate::htdocs_links::mklink_line(&self.xampp_root, link)
                    ));
                }
            }
        } else {
            lines.push("This backup has no file copy.".into());
        }
        lines.extend([
            String::new(),
            "4. Finish".into(),
            "---------".into(),
            "Start Apache again, then check your sites and data.".into(),
        ]);
        let failed: Vec<&DatabaseExportRecord> =
            self.databases.iter().filter(|d| !d.success).collect();
        if !failed.is_empty() || !self.excluded_databases.is_empty() {
            lines.extend([
                String::new(),
                "Not in this backup".into(),
                "------------------".into(),
            ]);
            for d in failed {
                lines.push(format!(
                    "- {}: the export failed ({})",
                    d.name,
                    d.error.as_deref().unwrap_or("no reason recorded")
                ));
            }
            for name in &self.excluded_databases {
                lines.push(format!("- {name}: left out of this backup"));
            }
        }
        lines.extend([
            String::new(),
            "About consistency".into(),
            "-----------------".into(),
            "Each InnoDB database was exported as one consistent snapshot. MyISAM and Aria".into(),
            "tables aren't transactional: if something wrote to them during the backup, the".into(),
            "export can mix older and newer rows, and each database was exported at a".into(),
            "slightly different moment.".into(),
            String::new(),
        ]);
        lines.join("\r\n")
    }

    pub fn load(backup_dir: &Path) -> Result<Self, String> {
        let path = Self::path_in(backup_dir);
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("read {}: {}", path.display(), e))?;
        let manifest: Self =
            serde_json::from_str(&raw).map_err(|e| format!("parse manifest: {e}"))?;
        if !(1..=Self::SCHEMA_VERSION).contains(&manifest.schema_version) {
            return Err("unsupported backup manifest version".into());
        }
        Ok(manifest)
    }

    /// Every export it attempted succeeded. Says nothing about scope.
    pub fn is_complete(&self) -> bool {
        self.databases.iter().all(|d| d.success)
    }

    /// Set out to back up the whole install: every database (accounts and
    /// grants included) and the file copy. Only such a backup can become
    /// `latest-backup.json` or stand behind a full upgrade.
    ///
    /// `FullExceptConfirmedCorrupt` counts too: it's a full backup minus a
    /// short, explicitly-confirmed list of databases this tool could not
    /// repair, not an arbitrary partial selection.
    pub fn is_full_install_scope(&self) -> bool {
        matches!(
            self.scope,
            BackupScope::AllDatabases | BackupScope::FullExceptConfirmedCorrupt
        ) && self.file_copy.is_some()
    }

    /// What the backup holds, before verification (run `verify` for that).
    pub fn summary_label(&self) -> &'static str {
        if self.databases.is_empty() {
            "NO DATABASE EXPORTS"
        } else if !self.is_complete() {
            "PARTIAL BACKUP (some database exports failed)"
        } else if self.scope == BackupScope::Unrecorded {
            "OLDER BACKUP (accounts and grants were not included)"
        } else if self.scope == BackupScope::SelectedDatabases {
            "SELECTED DATABASES ONLY (not a full backup)"
        } else if self.scope == BackupScope::FullExceptConfirmedCorrupt {
            "COMPLETE BACKUP (confirmed-corrupt databases excluded; not verified yet; run verify)"
        } else if self.file_copy.is_none() {
            "DATABASES ONLY (no file copy)"
        } else {
            "COMPLETE BACKUP (not verified yet; run verify)"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditReport {
    pub created_at: DateTime<Utc>,
    pub install: XamppInstall,
    pub workflow: crate::phase::WorkflowStatus,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub severity: FindingSeverity,
    pub area: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FindingSeverity {
    Info,
    Warn,
    Blocker,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, file: &str, success: bool) -> DatabaseExportRecord {
        DatabaseExportRecord {
            name: name.into(),
            sql_file: PathBuf::from(file),
            bytes: 1,
            sha256: String::new(),
            success,
            error: (!success).then(|| "mysqldump exited with 2".into()),
        }
    }

    fn manifest(databases: Vec<DatabaseExportRecord>) -> BackupManifest {
        let root = PathBuf::from(r"C:\xampp");
        BackupManifest {
            schema_version: BackupManifest::SCHEMA_VERSION,
            created_at: Utc::now(),
            xampp_root: root.clone(),
            install_snapshot: XamppInstall {
                root: root.clone(),
                apache: None,
                mysql: Some(crate::discover::ComponentInfo {
                    path: root.join(r"mysql\bin\mysqld.exe"),
                    version_hint: "mysqld.exe  Ver 10.4.32-MariaDB for Win64".into(),
                }),
                php: None,
                htdocs: root.join("htdocs"),
                services: Vec::new(),
                detected_databases: Vec::new(),
                database_discovery_error: None,
            },
            databases,
            excluded_databases: Vec::new(),
            file_copy: None,
            notes: Vec::new(),
            scope: BackupScope::AllDatabases,
        }
    }

    #[test]
    fn the_restore_guide_names_each_database_file_the_version_and_the_port() {
        let m = manifest(vec![
            record("mysql", "sql/database-0001.sql", true),
            record("shop", "sql/database-0002.sql", true),
        ]);
        let guide = m.restore_guide(3307);
        assert!(guide.contains("10.4.32-MariaDB"), "{guide}");
        assert!(guide.contains(r"C:\xampp"), "{guide}");
        assert!(
            guide.contains(
                r#"shop:
  "C:\xampp\mysql\bin\mysql.exe" --protocol=tcp --port=3307 -u root -p --max-allowed-packet=1G < "sql\database-0002.sql""#
                    .replace('\n', "\r\n")
                    .as_str()
            ),
            "{guide}"
        );
        // Accounts get their own, guarded step, not the per-database list.
        assert!(!guide.contains("mysql:\r\n"), "{guide}");
        assert!(guide.contains("FLUSH PRIVILEGES"), "{guide}");
        assert!(guide.contains("This backup has no file copy."), "{guide}");
        assert!(!guide.contains("Not in this backup\r\n"), "{guide}");
    }

    #[test]
    fn the_restore_guide_raises_the_packet_limit_before_the_first_import() {
        let guide =
            manifest(vec![record("shop", "sql/database-0001.sql", true)]).restore_guide(3306);
        let set_global = guide
            .find(r#"-u root -p --max-allowed-packet=1G -e "SET GLOBAL max_allowed_packet=1073741824;""#)
            .unwrap_or_else(|| panic!("{guide}"));
        let first_import = guide.find("< \"sql\\database-0001.sql\"").unwrap();
        assert!(set_global < first_import, "{guide}");
        assert!(guide.contains("lasts until MariaDB\r\nrestarts"), "{guide}");
    }

    #[test]
    fn the_restore_guide_limits_the_same_version_rule_to_the_accounts() {
        let guide = manifest(vec![
            record("mysql", "sql/database-0001.sql", true),
            record("shop", "sql/database-0002.sql", true),
        ])
        .restore_guide(3306);
        assert!(
            !guide.contains("- Restore into the same MariaDB version"),
            "{guide}"
        );
        assert!(
            guide.contains("or a newer one. Only the accounts (step 2) need the same version."),
            "{guide}"
        );
        assert!(guide.contains("Import it only into the same"), "{guide}");
    }

    #[test]
    fn the_restore_guide_says_which_databases_a_partial_backup_lacks() {
        let mut m = manifest(vec![
            record("shop", "sql/database-0001.sql", true),
            record("blog", "sql/database-0002.sql", false),
        ]);
        m.excluded_databases = vec!["crm".into()];
        let guide = m.restore_guide(3306);
        assert!(
            guide.contains("- blog: the export failed (mysqldump exited with 2)"),
            "{guide}"
        );
        assert!(guide.contains("- crm: left out of this backup"), "{guide}");
        assert!(!guide.contains("database-0002.sql"), "{guide}");
        assert!(
            guide.contains("Not in this backup. Recreate any accounts"),
            "{guide}"
        );
    }

    #[test]
    fn the_restore_guide_says_newer_tables_stay_and_how_to_start_clean() {
        let guide =
            manifest(vec![record("shop", "sql/database-0001.sql", true)]).restore_guide(3306);
        assert!(guide.contains("Tables created after the"), "{guide}");
        assert!(guide.contains("DROP DATABASE name;"), "{guide}");
        assert!(
            !guide.contains("Restoring a database replaces its tables"),
            "{guide}"
        );
    }

    #[test]
    fn the_restore_guide_lists_the_htdocs_links_to_make_again() {
        let mut m = manifest(vec![record("shop", "sql/database-0001.sql", true)]);
        m.file_copy = Some(FileCopySummary {
            tool: "robocopy".into(),
            exit_code: 1,
            log_path: PathBuf::from("robocopy.log"),
            dirs_copied: Some(1),
            files_copied: Some(1),
            files_skipped: Some(0),
            files_failed: Some(0),
            htdocs_links: vec![crate::htdocs_links::HtdocsLink {
                path: PathBuf::from(r"app\node_modules\@me\shared"),
                target: PathBuf::from(r"app\packages\shared"),
            }],
        });
        let guide = m.restore_guide(3306);
        assert!(
            guide.contains(
                r#"  mklink /J "C:\xampp\htdocs\app\node_modules\@me\shared" "C:\xampp\htdocs\app\packages\shared""#
            ),
            "{guide}"
        );
        // Without links, no such section.
        m.file_copy.as_mut().unwrap().htdocs_links.clear();
        assert!(!m.restore_guide(3306).contains("mklink"));
    }

    #[test]
    fn saving_a_manifest_writes_the_restore_guide_beside_it() {
        let dir = std::env::temp_dir().join(format!(
            "xampp-toolbox-restore-guide-{:016x}",
            rand::random::<u64>()
        ));
        let m = manifest(vec![record("shop", "sql/database-0001.sql", true)]);
        m.save(&dir).unwrap();
        let guide = std::fs::read_to_string(BackupManifest::restore_guide_path(&dir)).unwrap();
        assert!(guide.starts_with("How to restore this XAMPP Toolbox backup\r\n"));
        assert!(guide.contains("database-0001.sql"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
