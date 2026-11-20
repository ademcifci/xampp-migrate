//! Post-fix acceptance checks for the original three helper reproductions.
//! Full real-resume coverage lives in xampp-migrate/tests/real_stack.rs.
use std::path::PathBuf;
use xampp_migrate::autopilot::{validate_inputs, AutopilotInputs, AutopilotRun, PrepareExecutor, PrepareTask, RealExecutor};
use xampp_migrate::discover::XamppInstall;
use xampp_migrate::manifest::{BackupManifest, FileCopySummary};

fn main() {
    let fixture = std::env::temp_dir().join(format!("xampp-independent-review-{}", std::process::id()));
    assert!(!fixture.exists(), "fixture must be new");
    std::fs::create_dir_all(&fixture).unwrap();
    let result = std::panic::catch_unwind(|| reproduce(&fixture));
    // Only our freshly-created fixture directory is removed.
    std::fs::remove_dir_all(&fixture).unwrap();
    if let Err(panic) = result { std::panic::resume_unwind(panic); }
}

fn reproduce(fixture: &PathBuf) {
    let prod = fixture.join("production");
    std::fs::create_dir_all(&prod).unwrap();
    let inputs = AutopilotInputs {
        work_root: fixture.join("missing-parent").join("..").join("production").join("work"),
        production_root: prod.clone(),
        rollback_root: fixture.join("rollback"),
        staged_version: "8.2.12".into(),
        archive_path: None, databases: vec![], exclude_databases: vec![],
        allow_partial_backup: false, wordpress_sites: vec![], preserve_acls: false,
        keep_test_stack_running: false, rollback_on_http_regression: true,
        extra_health_urls: vec![],
    };
    assert!(validate_inputs(&inputs).is_err());
    println!("FIX VERIFIED: unsafe nonexistent work path is rejected before creation.");
    std::fs::create_dir_all(&inputs.work_root).unwrap();
    assert!(std::fs::canonicalize(&inputs.work_root).unwrap().starts_with(std::fs::canonicalize(&prod).unwrap()));
    assert!(validate_inputs(&inputs).is_err());
    println!("FIX VERIFIED: the created alias is rejected too.");

    let run = AutopilotRun::new(AutopilotInputs { work_root: fixture.join("work"), ..inputs });
    assert!(!RealExecutor.still_valid(PrepareTask::StartTestDb, &run));
    assert!(!RealExecutor.still_valid(PrepareTask::InitTestDb, &run));
    assert!(!run.inputs.work_root.exists());
    println!("FIX VERIFIED: missing database initialization/start outputs are invalidated.");

    let backup = fixture.join("backup");
    std::fs::create_dir_all(backup.join("files")).unwrap();
    let copied_file = backup.join("files").join("site.php");
    std::fs::write(&copied_file, b"<?php echo 'intact';").unwrap();
    std::fs::write(backup.join("robocopy.log"), "review fixture").unwrap();
    let manifest = BackupManifest {
        schema_version: BackupManifest::SCHEMA_VERSION,
        created_at: Default::default(),
        xampp_root: prod.clone(),
        install_snapshot: XamppInstall {
            root: prod.clone(), apache: None, mysql: None, php: None,
            htdocs: prod.join("htdocs"), services: vec![], detected_databases: vec![],
            database_discovery_error: None,
        },
        databases: vec![], excluded_databases: vec![], notes: vec![],
        file_copy: Some(FileCopySummary {
            tool: "robocopy".into(), exit_code: 1, log_path: "robocopy.log".into(),
            dirs_copied: Some(0), files_copied: Some(1), files_skipped: Some(0), files_failed: Some(0),
        }),
    };
    manifest.save(&backup).unwrap();
    xampp_migrate::file_inventory::FileInventory::capture(&backup.join("files")).unwrap().save(&backup.join("file-inventory.json")).unwrap();
    assert!(xampp_migrate::verify::verify_backup(&backup).errors.is_empty());
    std::fs::write(copied_file, b"").unwrap();
    let verified = xampp_migrate::verify::verify_backup(&backup);
    assert!(!verified.errors.is_empty());
    assert_eq!(verified.file_copy_ok, Some(false));
    println!("FIX VERIFIED: truncating the backed-up PHP file fails verification.");
}
