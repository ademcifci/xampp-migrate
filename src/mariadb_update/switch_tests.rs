use super::*;
use std::cell::RefCell;

/// Records what rollback asks of the server.
#[derive(Default)]
struct FakeDb {
    calls: RefCell<Vec<&'static str>>,
}

impl DbControl for FakeDb {
    fn start(&self) -> Result<()> {
        self.calls.borrow_mut().push("start");
        Ok(())
    }
    fn stop(&self) -> Result<()> {
        self.calls.borrow_mut().push("stop");
        Ok(())
    }
    fn is_running(&self) -> bool {
        false
    }
    fn describe(&self) -> String {
        "fake".into()
    }
}

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    work: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

impl Fixture {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!("xampp-mariadb-switch-{:016x}", rand::random::<u64>()));
        let root = base.join("instance");
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        Self { base, root, work }
    }

    /// A MariaDB folder whose version is recorded in `VERSION` for the fake check.
    fn mysql_folder(&self, name: &str, version: &str, data: &str) {
        let dir = self.root.join(name);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("bin").join("mysqld.exe"), "").unwrap();
        std::fs::write(dir.join("VERSION"), version).unwrap();
        std::fs::write(dir.join("data").join("marker"), data).unwrap();
    }

    fn journal(&self, step: SwitchStep) -> SwitchJournal {
        SwitchJournal {
            xampp_root: self.root.clone(),
            test_instance: true,
            from_version: "10.4.32".into(),
            to_version: "10.11.19".into(),
            previous_dir: self.root.join("mysql-previous-10.4.32"),
            incoming_dir: self.root.join("mysql-incoming-10.11.19"),
            failed_dir: None,
            backup_dir: None,
            step,
            message: None,
            started_at: Utc::now(),
            switched_at: None,
            updated_at: Utc::now(),
        }
    }

    fn rollback(&self, journal: &mut SwitchJournal, db: &FakeDb) -> Result<()> {
        rollback_with(journal, &self.work, db, &|root| std::fs::read_to_string(root.join("mysql").join("VERSION")).ok())
    }

    fn data(&self) -> String {
        std::fs::read_to_string(self.root.join("mysql").join("data").join("marker")).unwrap()
    }
}

#[test]
fn interrupted_between_the_renames_puts_the_old_folder_back() {
    let f = Fixture::new();
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    f.mysql_folder("mysql-incoming-10.11.19", "10.11.19", "copy");
    let mut journal = f.journal(SwitchStep::OldMovedAside);
    let db = FakeDb::default();
    f.rollback(&mut journal, &db).unwrap();
    assert_eq!(f.data(), "original");
    assert!(!journal.previous_dir.exists() && !journal.incoming_dir.exists());
    assert!(journal.failed_dir.is_none());
    assert_eq!(journal.step, SwitchStep::RolledBack);
    assert_eq!(*db.calls.borrow(), ["stop", "start"]);
    assert_eq!(load_journal(&f.work).unwrap().step, SwitchStep::RolledBack, "journaled");
}

#[test]
fn after_the_swap_the_new_folder_is_kept_as_failed_and_the_original_data_returns() {
    let f = Fixture::new();
    // The second rename finished but the crash came before its journal write.
    f.mysql_folder("mysql", "10.11.19", "upgraded");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    let mut journal = f.journal(SwitchStep::OldMovedAside);
    f.rollback(&mut journal, &FakeDb::default()).unwrap();
    assert_eq!(f.data(), "original", "the old server never sees upgraded data");
    let failed = journal.failed_dir.clone().unwrap();
    assert!(failed.file_name().unwrap().to_string_lossy().starts_with("mysql-failed-10.11.19-"));
    assert_eq!(std::fs::read_to_string(failed.join("data").join("marker")).unwrap(), "upgraded", "kept, not deleted");
}

#[test]
fn before_the_swap_only_the_incoming_copy_is_removed() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.4.32", "original");
    f.mysql_folder("mysql-incoming-10.11.19", "10.11.19", "partial copy");
    let mut journal = f.journal(SwitchStep::DbStopped);
    let db = FakeDb::default();
    f.rollback(&mut journal, &db).unwrap();
    assert_eq!(f.data(), "original");
    assert!(!journal.incoming_dir.exists());
    assert!(journal.failed_dir.is_none());
    assert_eq!(*db.calls.borrow(), ["stop", "start"]);
}

#[test]
fn rollback_refuses_to_start_anything_it_cannot_verify() {
    let f = Fixture::new();
    let mut journal = f.journal(SwitchStep::NewInPlace);
    let db = FakeDb::default();
    assert!(f.rollback(&mut journal, &db).unwrap_err().to_string().contains("put the previous MariaDB back by hand"));
    assert_eq!(*db.calls.borrow(), ["stop"], "never started");

    // A folder that reports the wrong version isn't started either.
    f.mysql_folder("mysql", "10.11.19", "upgraded");
    let db = FakeDb::default();
    let mut journal = f.journal(SwitchStep::Switched);
    journal.previous_dir = f.root.join("mysql-previous-missing");
    assert!(f.rollback(&mut journal, &db).unwrap_err().to_string().contains("not 10.4.32"));
    assert_eq!(*db.calls.borrow(), ["stop"]);
}

#[test]
fn finalize_deletes_only_this_updates_folders_inside_the_install() {
    let f = Fixture::new();
    f.mysql_folder("mysql", "10.11.19", "upgraded");
    f.mysql_folder("mysql-previous-10.4.32", "10.4.32", "original");
    for dir in ["apache", "php", "htdocs"] {
        std::fs::create_dir_all(f.root.join(dir)).unwrap();
    }
    let mut journal = f.journal(SwitchStep::NewInPlace);
    journal.save(&f.work).unwrap();
    assert!(finalize(Some(&f.root), &f.work, true).is_err(), "an unfinished switch can't be finalized");
    journal.set(&f.work, SwitchStep::Switched).unwrap();
    // Without --delete-old the previous folder (the rollback) stays.
    let report = finalize(Some(&f.root), &f.work, false).unwrap();
    assert!(report.deleted.is_empty() && journal.previous_dir.exists());
    assert!(!journal_path(&f.work).exists() && report.journal_archived_to.is_file());

    journal.save(&f.work).unwrap();
    let report = finalize(Some(&f.root), &f.work, true).unwrap();
    assert_eq!(report.deleted, [journal.previous_dir.clone()]);
    assert!(f.root.join("mysql").exists(), "the live folder is never touched");

    // A previous folder outside the install, or not named by this mode, is kept.
    let outside = f.base.join("mysql-previous-10.4.32");
    std::fs::create_dir_all(&outside).unwrap();
    journal.previous_dir = outside.clone();
    journal.save(&f.work).unwrap();
    assert_eq!(finalize(Some(&f.root), &f.work, true).unwrap().kept, [outside]);
}

#[test]
fn the_old_version_copy_rewrites_uca1400_on_non_utf8_but_ascii_lines() {
    let f = Fixture::new();
    let full = f.work.join("full.sql");
    std::fs::write(
        &full,
        b"CREATE TABLE `t` DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_uca1400_ai_ci;\n",
    )
    .unwrap();
    let old = f.work.join("old.sql");
    write_dump_for_old_version(&full, &old).unwrap();
    let text = std::fs::read_to_string(&old).unwrap();
    assert!(text.contains("utf8mb4_unicode_520_ci"), "{text}");
}

#[test]
fn the_old_version_copy_of_a_dump_drops_the_sandbox_line_and_new_collations() {
    let f = Fixture::new();
    let full = f.work.join("full.sql");
    std::fs::write(
        &full,
        "/*M!999999\\- enable the sandbox mode */ \n-- MariaDB dump 10.20-11.8.9-MariaDB\n\
         CREATE TABLE `t` (`s` varchar(20) COLLATE utf8mb4_uca1400_ai_ci) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_uca1400_ai_ci;\n\
         CREATE TABLE `u` (`s` varchar(20)) DEFAULT CHARSET=utf8mb3 COLLATE=utf8mb3_uca1400_as_cs;\n\
         INSERT INTO `t` VALUES ('keep _uca1400_ in data? only in names');\n",
    )
    .unwrap();
    let old = f.work.join("old.sql");
    write_dump_for_old_version(&full, &old).unwrap();
    let text = std::fs::read_to_string(&old).unwrap();
    assert!(text.starts_with("-- MariaDB dump"), "{text}");
    assert!(!text.contains("utf8mb4_uca1400") && !text.contains("utf8mb3_uca1400"), "{text}");
    assert!(text.contains("COLLATE=utf8mb4_unicode_520_ci") && text.contains("COLLATE=utf8mb3_unicode_520_ci"));
}

#[test]
fn partial_backup_manifest_is_not_reused() {
    use crate::discover::XamppInstall;
    use crate::manifest::{BackupManifest, DatabaseExportRecord};
    let expected: BTreeSet<String> = ["mysql", "wp"].into_iter().map(str::to_owned).map(|s| s.to_ascii_lowercase()).collect();
    let root = PathBuf::from(r"C:\xampp");
    let manifest = BackupManifest {
        schema_version: BackupManifest::SCHEMA_VERSION,
        created_at: Utc::now(),
        xampp_root: root.clone(),
        install_snapshot: XamppInstall {
            root: root.clone(),
            apache: None,
            mysql: None,
            php: None,
            htdocs: root.join("htdocs"),
            services: vec![],
            detected_databases: vec![],
            database_discovery_error: None,
        },
        databases: vec![DatabaseExportRecord {
            name: "wp".into(),
            sql_file: PathBuf::from("sql/database-0000.sql"),
            bytes: 1,
            sha256: String::new(),
            success: true,
            error: None,
        }],
        excluded_databases: vec![],
        file_copy: None,
        notes: vec![],
    };
    assert!(!backup_covers_install(&manifest, &expected));
}
