//! `backup` -> `verify` round trip against a fake XAMPP install directory
//! (just the directory shape `discover::is_probable_xampp` checks for, no
//! real Apache/MySQL/PHP binaries) so neither a live XAMPP install nor a
//! reachable MariaDB server is required. `list_databases` and
//! `list_xampp_services` both degrade gracefully (empty list) when the
//! binaries they'd otherwise shell out to aren't present, so this never
//! attempts a real DB connection or touches any real Windows service.

use std::path::PathBuf;

use xampp_toolbox::backup::{latest_backup_dir, run_backup, BackupOptions};
use xampp_toolbox::manifest::BackupManifest;
use xampp_toolbox::verify::verify_backup;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("xampp-toolbox-it-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn fake_xampp_root(dir_tag: &str) -> PathBuf {
    let root = temp_dir(dir_tag);
    for sub in ["apache", "mysql", "mysql/data", "php", "htdocs"] {
        std::fs::create_dir_all(root.join(sub)).unwrap();
    }
    std::fs::write(root.join("htdocs").join("index.php"), b"<?php echo 1; ?>").unwrap();
    root
}

#[test]
fn backup_then_verify_round_trips_with_no_databases_and_no_file_copy() {
    let xampp_root = fake_xampp_root("backup-no-copy-xampp");
    let work_root = temp_dir("backup-no-copy-work");

    let (backup_dir, manifest) = run_backup(BackupOptions {
        xampp_root: Some(xampp_root.clone()),
        work_root: work_root.clone(),
        databases: vec![],
        exclude_databases: vec![],
        skip_file_copy: true,
        db_password: None,
        allow_partial_exports: false,
    })
    .expect("backup against a fake install with no reachable DB should still succeed");

    assert!(manifest.databases.is_empty());
    assert!(manifest.file_copy.is_none());

    // A database-only backup is never "latest": staging and a full upgrade
    // need the file copy too.
    assert_eq!(latest_backup_dir(&work_root).expect("no ambiguity"), None);
    let report = verify_backup(&backup_dir);
    assert_eq!(report.summary, "DATABASES-ONLY BACKUP VERIFIED (no file copy)", "{:?}", report.errors);
    assert!(report.errors.is_empty() && report.integrity_ok);
    assert!(!report.full_install && !report.usable_for_full_upgrade(false));

    let _ = std::fs::remove_dir_all(&xampp_root);
    let _ = std::fs::remove_dir_all(&work_root);
}

#[test]
fn backup_then_verify_round_trips_with_real_robocopy_file_copy() {
    let xampp_root = fake_xampp_root("backup-with-copy-xampp");
    let work_root = temp_dir("backup-with-copy-work");

    let manifest = run_backup(BackupOptions {
        xampp_root: Some(xampp_root.clone()),
        work_root: work_root.clone(),
        databases: vec![],
        exclude_databases: vec![],
        skip_file_copy: false,
        db_password: None,
        allow_partial_exports: false,
    })
    .expect("backup with file copy against a fake install should succeed")
    .1;

    let file_copy = manifest.file_copy.as_ref().expect("file copy should have run");
    assert_eq!(file_copy.tool, "robocopy");

    let backup_dir = latest_backup_dir(&work_root)
        .expect("backup dir should exist")
        .expect("backup dir should exist");
    assert!(backup_dir.join("files").join("htdocs").join("index.php").is_file());

    let report = verify_backup(&backup_dir);
    assert_eq!(report.summary, "COMPLETE BACKUP VERIFIED", "{:?}", report.errors);
    assert_eq!(report.file_copy_ok, Some(true));

    let _ = std::fs::remove_dir_all(&xampp_root);
    let _ = std::fs::remove_dir_all(&work_root);
}

#[test]
fn verify_flags_a_database_export_marked_failed_at_backup_time() {
    let xampp_root = fake_xampp_root("verify-partial-xampp");
    let work_root = temp_dir("verify-partial-work");

    // Write a backup manifest directly, simulating what run_backup would
    // produce if a mysqldump call had failed for one database.
    let backup_dir = work_root.join("backups").join("20260101-000000");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let manifest = BackupManifest {
        schema_version: BackupManifest::SCHEMA_VERSION,
        created_at: chrono::Utc::now(),
        xampp_root: xampp_root.clone(),
        install_snapshot: xampp_toolbox::discover::discover(Some(&xampp_root)).unwrap(),
        databases: vec![xampp_toolbox::manifest::DatabaseExportRecord {
            name: "broken_db".to_string(),
            sql_file: PathBuf::from("sql/broken_db.sql"),
            bytes: 0,
            sha256: String::new(),
            success: false,
            error: Some("mysqldump exited non-zero".to_string()),
        }],
        excluded_databases: vec![],
        file_copy: None,
        notes: vec![],
        scope: xampp_toolbox::manifest::BackupScope::AllDatabases,
    };
    manifest.save(&backup_dir).unwrap();

    let report = verify_backup(&backup_dir);
    assert_eq!(report.summary, "VERIFICATION FAILED");
    assert_eq!(report.database_checks.len(), 1);
    assert!(!report.database_checks[0].ok);
    assert!(!report.errors.is_empty());

    let _ = std::fs::remove_dir_all(&xampp_root);
    let _ = std::fs::remove_dir_all(&work_root);
}
