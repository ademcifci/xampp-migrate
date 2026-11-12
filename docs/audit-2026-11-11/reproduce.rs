//! Disposable, vendor-free audit probes. Takes a new scratch directory argument.
use std::{fs, path::Path};
use xampp_toolbox::{config_diff, production_config, stage};

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn main() {
    let scratch = std::path::absolute(std::env::args().nth(1).expect("scratch directory")).unwrap();
    assert!(!scratch.exists(), "use a new scratch directory");
    fs::create_dir_all(&scratch).unwrap();
    let work = scratch.join("work");
    let staged = stage::staged_xampp_root(&work, "9.9.9");
    let preview = scratch.join("preview");
    let production = Path::new(r"E:\audit-selected-xampp-not-created");
    put(&staged.join("apache/conf/httpd.conf"),
        "ServerRoot \"C:/xampp/apache\"\nListen 80\nDocumentRoot \"/xampp/htdocs\"\n<Directory \"/xampp/htdocs\">\n</Directory>\n");
    put(&staged.join("mysql/bin/my.ini"),
        "[mysqld]\nport=3306\nbasedir=C:/xampp/mysql\ndatadir=C:/xampp/mysql/data\n");
    production_config::write_production_configs(&work, "9.9.9", &preview, production).unwrap();
    println!("PROMOTION CONFIG:\n{}", fs::read_to_string(preview.join("apache/conf/httpd.conf")).unwrap());
    println!("PROMOTION PROBLEMS: {:?}", production_config::production_config_problems(&preview, &work));
    assert!(production_config::ensure_production_configs(&preview, &work).is_ok());
    assert!(fs::read_to_string(preview.join("apache/conf/httpd.conf")).unwrap().contains("\"/xampp/htdocs\""));

    let current = scratch.join("content-current");
    let next = scratch.join("content-preview");
    fs::create_dir_all(next.join("MercuryMail/MAIL")).unwrap();
    put(&current.join("MercuryMail/MAIL/user/old.msg"), "old backed-up message");
    let recorded = config_diff::compare(&current, &next);
    println!("REVIEWED CONTENT: {:?}", recorded.content_only_in_current);
    put(&current.join("MercuryMail/MAIL/user/new.msg"), "new message after backup and review");
    let added = config_diff::content_added_since(&current, &next, &recorded);
    println!("NEW CONTENT DETECTED AFTER REVIEW: {added:?}");
    assert!(added.is_empty());
    let signature_work = scratch.join("signature-work");
    let backup = signature_work.join("backups/fixture");
    put(&backup.join("files/sample.txt"), "original site file");
    put(&backup.join("sql/mysql.sql"), "dump");
    put(&backup.join("robocopy.log"), "fixture");
    let manifest = r#"{
      "schema_version": 2, "created_at": "2026-11-11T00:00:00Z",
      "xampp_root": "C:\\audit-fictional-xampp",
      "install_snapshot": {"root":"C:\\audit-fictional-xampp", "apache":null,
        "mysql":null,"php":null,"htdocs":"C:\\audit-fictional-xampp\\htdocs",
        "services":[],"detected_databases":[]},
      "databases":[{"name":"mysql","sql_file":"sql/mysql.sql","bytes":4,
        "sha256":"HASH_PLACEHOLDER","success":true,"error":null}],
      "excluded_databases":[],"notes":[],"scope":"all_databases",
      "file_copy":{"tool":"robocopy","exit_code":1,"log_path":"robocopy.log",
        "dirs_copied":0,"files_copied":1,"files_skipped":0,"files_failed":0}
    }"#.replace("HASH_PLACEHOLDER", &xampp_toolbox::hash::sha256_file(&backup.join("sql/mysql.sql")).unwrap());
    put(&backup.join("backup-manifest.json"), &manifest);
    let inventory = xampp_toolbox::file_inventory::FileInventory::capture(&backup.join("files")).unwrap();
    inventory.save(&backup.join("file-inventory.json")).unwrap();
    let initial = xampp_toolbox::verify::verify_backup(&backup);
    assert!(initial.usable_for_full_upgrade(false), "{initial:?}");
    put(&backup.join("files/sample.txt"), "");
    assert!(inventory.verify(&backup.join("files")).is_err());
    let repeated = xampp_toolbox::verify::verify_backup(&backup);
    println!("VERIFY AFTER TRUNCATING BACKED-UP SITE FILE: {}", repeated.summary);
    println!("TRUNCATED BACKUP ACCEPTED FOR UPGRADE: {}", repeated.usable_for_full_upgrade(false));
    println!("TRUNCATED BACKUP STILL VERIFIED: {}", xampp_toolbox::verify::backup_still_verified(&backup, false));
    assert!(repeated.usable_for_full_upgrade(false));
    assert!(xampp_toolbox::verify::backup_still_verified(&backup, false));
    let mut manifest = xampp_toolbox::manifest::BackupManifest::load(&backup).unwrap();
    // This is a damaged export file, with no database-server diagnosis.
    manifest.databases[0].bytes = 1932;
    manifest.save(&backup).unwrap();
    let pointer = format!(r#"{{"path":"{}","created_at":"2026-11-11T00:00:00Z"}}"#,
        std::path::absolute(&backup).unwrap().display().to_string().replace('\\', "/"));
    put(&signature_work.join("latest-backup.json"), &pointer);
    let session = xampp_toolbox::cutover_wizard::start_session(
        signature_work, scratch.join("fictional-install"), "9.9.9".into(),
        scratch.join("fictional-rollback"), false).unwrap();
    let candidates = xampp_toolbox::cutover_wizard::repair_candidates(&session).unwrap();
    println!("CORRUPT DATABASE CANDIDATES FROM EXPORT SIZE MISMATCH: {candidates:?}");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].detail, "size mismatch: expected 1932 got 4");
    let source = scratch.join("instance-source");
    let instance = scratch.join("test-instance");
    let external = std::path::absolute(scratch.join("shared-live-app")).unwrap();
    for dir in ["apache/conf", "mysql", "php", "htdocs"] {
        fs::create_dir_all(source.join(dir)).unwrap();
    }
    let source_fwd = std::path::absolute(&source).unwrap().display().to_string().replace('\\', "/");
    let external_fwd = external.display().to_string().replace('\\', "/");
    put(&source.join("apache/conf/httpd.conf"), &format!(
        "ServerRoot \"{source_fwd}/apache\"\nListen 80\nAlias /live \"{external_fwd}\"\nCustomLog \"{external_fwd}/access.log\" common\n"));
    put(&source.join("php/php.ini"), &format!(
        "[PHP]\nextension_dir=ext\nauto_prepend_file=\"{external_fwd}/bootstrap.php\"\n"));
    xampp_toolbox::php_update::test_instance::create(&source, &instance, 8181, None).unwrap();
    let conf = fs::read_to_string(instance.join("apache/conf/httpd.conf")).unwrap();
    let ini = fs::read_to_string(instance.join("php/php.ini")).unwrap();
    println!("TEST INSTANCE MARKER CREATED WITH EXTERNAL ALIAS/LOG/BOOTSTRAP: {}",
        instance.join(xampp_toolbox::php_update::test_instance::MARKER_FILE).is_file());
    println!("EXTERNAL ALIAS AND LOG RETAINED: {}", conf.contains(&external_fwd));
    println!("EXTERNAL PHP BOOTSTRAP RETAINED: {}", ini.contains(&external_fwd));
    assert!(conf.contains(&external_fwd) && ini.contains(&external_fwd));
    println!("All five audit probes reproduced; only scratch files were written.");
}
