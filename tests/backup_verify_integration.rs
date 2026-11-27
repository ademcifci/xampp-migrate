//! `backup` -> `verify` round trip against a fake XAMPP install directory
//! (just the directory shape `discover::is_probable_xampp` checks for, no
//! real Apache/MySQL/PHP binaries) so neither a live XAMPP install nor a
//! reachable MariaDB server is required. Without MariaDB's client a full
//! backup is refused (it couldn't list the databases); named databases skip
//! the listing, so the file copy can still be exercised. This never attempts
//! a real DB connection or touches any real Windows service.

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

/// Audit 2026-11-06: with mysql\bin\mysql.exe missing (quarantined, or a
/// broken earlier swap) this used to produce an empty backup reported as
/// "COMPLETE BACKUP VERIFIED", with mysql\data left out of the file copy.
#[test]
fn a_full_backup_is_refused_when_mariadbs_client_is_missing() {
    for skip_file_copy in [true, false] {
        let xampp_root = fake_xampp_root("backup-no-client-xampp");
        let work_root = temp_dir("backup-no-client-work");
        std::fs::create_dir_all(xampp_root.join("mysql/data/shop")).unwrap();

        let err = run_backup(BackupOptions {
            xampp_root: Some(xampp_root.clone()),
            work_root: work_root.clone(),
            databases: vec![],
            exclude_databases: vec![],
            skip_file_copy,
            db_password: None,
            allow_partial_exports: true,
            confirmed_corrupt_exclusions: vec![],
            include_mailpit_messages: false,
        })
        .expect_err("no database list, no backup")
        .to_string();
        assert!(err.contains("mysql.exe"), "{err}");
        assert_eq!(
            latest_backup_dir(&work_root).expect("no ambiguity"),
            None,
            "nothing became the latest backup"
        );

        let _ = std::fs::remove_dir_all(&xampp_root);
        let _ = std::fs::remove_dir_all(&work_root);
    }
}

#[test]
fn backup_then_verify_round_trips_with_real_robocopy_file_copy() {
    let xampp_root = fake_xampp_root("backup-with-copy-xampp");
    let work_root = temp_dir("backup-with-copy-work");

    // A named database skips the server listing; its export then fails
    // (no mysqldump here), which the backup must record, not hide.
    let (backup_dir, manifest) = run_backup(BackupOptions {
        xampp_root: Some(xampp_root.clone()),
        work_root: work_root.clone(),
        databases: vec!["shop".into()],
        exclude_databases: vec![],
        skip_file_copy: false,
        db_password: None,
        allow_partial_exports: true,
        confirmed_corrupt_exclusions: vec![],
        include_mailpit_messages: false,
    })
    .expect("backup with file copy against a fake install should succeed");

    let file_copy = manifest
        .file_copy
        .as_ref()
        .expect("file copy should have run");
    assert_eq!(file_copy.tool, "robocopy");
    assert!(
        manifest.databases.len() == 1 && !manifest.databases[0].success,
        "{:?}",
        manifest.databases
    );
    assert!(backup_dir
        .join("files")
        .join("htdocs")
        .join("index.php")
        .is_file());
    assert_eq!(
        latest_backup_dir(&work_root).expect("no ambiguity"),
        None,
        "selected databases are never the latest full backup"
    );

    let report = verify_backup(&backup_dir);
    assert_eq!(report.file_copy_ok, Some(true), "{:?}", report.errors);
    assert_ne!(report.summary, "COMPLETE BACKUP VERIFIED");
    assert!(!report.usable_for_full_upgrade(true));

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
