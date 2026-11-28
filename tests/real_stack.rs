//! Explicit local qualification. Never uses production databases/services.
//! Reads vendor binaries/templates from XAMPP_TOOLBOX_TEST_VENDOR_ROOT and
//! runs copied binaries with fixture-only datadirs and explicit TCP ports.
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use xampp_toolbox::{
    autopilot::{
        AutopilotInputs, AutopilotRun, PrepareExecutor, PrepareTask, RealExecutor, Secrets,
        TaskStatus,
    },
    jobs::robocopy_mirror,
    stage::staged_xampp_root,
    test_db,
};

struct Fixture {
    root: PathBuf,
    source: Option<Child>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let work = self.root.join("work");
        let _ = test_db::stop_test_database(&work, "fixture");
        let _ = xampp_toolbox::apache_smoke::stop_test_apache(&work);
        if let Some(child) = self.source.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn sql(client: &Path, port: u16, password: Option<&str>, sql: &str) -> String {
    let mut command = Command::new(client);
    command.args([
        "--no-defaults",
        "--protocol=tcp",
        "--host=127.0.0.1",
        &format!("--port={port}"),
        "--user=root",
        "-N",
        "-B",
    ]);
    command.env_remove("MYSQL_PWD");
    if let Some(password) = password {
        command.env("MYSQL_PWD", password);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(sql.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "fixture SQL failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().into()
}

#[test]
#[ignore = "requires explicit vendor binaries and free isolated test ports; run with --ignored"]
fn real_export_fresh_import_credentials_rehearsal_and_restart() {
    let vendor = PathBuf::from(
        std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT")
            .expect("set XAMPP_TOOLBOX_TEST_VENDOR_ROOT to a vendor XAMPP tree"),
    );
    assert!(
        xampp_toolbox::ports::is_port_free(3307),
        "port 3307 already in use; qualification did not start"
    );
    assert!(
        xampp_toolbox::ports::is_port_free(8080),
        "port 8080 already in use; qualification did not start"
    );
    let root = std::env::temp_dir().join(format!(
        "xampp-real-qualification-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir(&root).unwrap();
    let mut fixture = Fixture {
        root: root.clone(),
        source: None,
    };
    let work = root.join("work");
    let stage = staged_xampp_root(&work, "fixture");
    let source = root.join("source");
    for path in [
        stage.join("mysql"),
        source.join("mysql"),
        source.join("apache"),
        source.join("php"),
        source.join("htdocs/site"),
        work.join("reports"),
    ] {
        std::fs::create_dir_all(path).unwrap();
    }
    for relative in [
        "mysql/bin",
        "mysql/backup",
        "mysql/share",
        "php",
        "apache/bin",
        "apache/modules",
    ] {
        if vendor.join(relative).is_dir() {
            robocopy_mirror(
                &vendor.join(relative),
                &stage.join(relative),
                &root.join(format!("copy-{}.log", relative.replace('/', "-"))),
            )
            .unwrap();
        }
    }
    robocopy_mirror(
        &stage.join("mysql/bin"),
        &source.join("mysql/bin"),
        &root.join("source-bin.log"),
    )
    .unwrap();
    robocopy_mirror(
        &stage.join("mysql/backup"),
        &source.join("mysql/data"),
        &root.join("source-data.log"),
    )
    .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let source_port = listener.local_addr().unwrap().port();
    drop(listener);
    let config = source.join("mysql/bin/my.ini");
    let base = stage.join("mysql").to_string_lossy().replace('\\', "/");
    let data = source
        .join("mysql/data")
        .to_string_lossy()
        .replace('\\', "/");
    std::fs::write(&config, format!("[client]\nport=3306\n[mysqld]\nbasedir=\"{base}\"\ndatadir=\"{data}\"\nport={source_port}\nbind-address=127.0.0.1\nskip-name-resolve\n")).unwrap();
    let child = Command::new(stage.join("mysql/bin/mysqld.exe"))
        .arg(format!("--defaults-file={}", config.display()))
        .arg("--console")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let owned_source = xampp_toolbox::owned_process::OwnedProcess::capture(
        child.id(),
        &stage.join("mysql/bin/mysqld.exe"),
        &config,
    )
    .unwrap();
    fixture.source = Some(child);
    let deadline = Instant::now() + Duration::from_secs(60);
    while xampp_toolbox::ports::is_port_free(source_port) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(owned_source.owns_port(source_port));
    let client = source.join("mysql/bin/mysql.exe");
    sql(&client, source_port, None, "CREATE DATABASE review_fixture CHARACTER SET latin1 COLLATE latin1_general_ci; CREATE TABLE review_fixture.messages (body VARCHAR(50)); INSERT INTO review_fixture.messages VALUES ('fixture hello'); SET PASSWORD = PASSWORD('source-fixture-secret');");
    std::fs::write(source.join("htdocs/site/wp-config.php"), "<?php\ndefine('DB_NAME','review_fixture');\ndefine('DB_USER','root');\ndefine('DB_PASSWORD','source-fixture-secret');\ndefine('DB_HOST','127.0.0.1');\n").unwrap();
    std::fs::write(source.join("htdocs/site/index.php"), "<?php require __DIR__.'/wp-config.php'; $db = new mysqli(DB_HOST,DB_USER,DB_PASSWORD,DB_NAME); echo $db->query('SELECT body FROM messages')->fetch_row()[0];").unwrap();
    let manifest = xampp_toolbox::backup::run_backup(xampp_toolbox::backup::BackupOptions {
        xampp_root: Some(source.clone()),
        work_root: work.clone(),
        databases: vec![],
        exclude_databases: vec![],
        skip_file_copy: false,
        db_password: Some("source-fixture-secret".into()),
        allow_partial_exports: false,
        confirmed_corrupt_exclusions: vec![],
        include_mailpit_messages: false,
    })
    .unwrap()
    .1;
    // An all-databases backup also includes the vendor template's system
    // databases. Qualify the coverage contract, not a fixture-specific count.
    assert_eq!(
        manifest.scope,
        xampp_toolbox::manifest::BackupScope::AllDatabases
    );
    assert!(manifest.is_complete());
    for required in ["mysql", "review_fixture"] {
        assert!(
            manifest
                .databases
                .iter()
                .any(|database| database.name == required && database.success),
            "missing successful export for {required}"
        );
    }
    assert!(manifest.databases.iter().all(|database| database.success));
    let backup = xampp_toolbox::backup::latest_backup_dir(&work)
        .unwrap()
        .expect("backup dir should exist");
    assert!(xampp_toolbox::verify::verify_backup(&backup)
        .errors
        .is_empty());
    test_db::init_test_database(&work, "fixture", &source).unwrap();
    test_db::start_test_database(&work, "fixture").unwrap();
    test_db::import_backup_sql(
        &work,
        "fixture",
        &backup,
        Some("source-fixture-secret"),
        false,
    )
    .unwrap();
    assert_eq!(
        test_db::mysql_query(
            &work,
            "fixture",
            "SELECT body FROM review_fixture.messages;",
            Some("intentionally-wrong-production-secret")
        )
        .unwrap(),
        "fixture hello"
    );
    assert_eq!(test_db::mysql_query(&work, "fixture", "SELECT DEFAULT_COLLATION_NAME FROM information_schema.SCHEMATA WHERE SCHEMA_NAME='review_fixture';", None).unwrap(), "latin1_general_ci");
    // This probe copies extracted vendor programs rather than qualifying
    // release download/extraction. Seed their fixture-only pin and completion
    // evidence so resume exercises lost-datadir recovery, not an unpinned or
    // interrupted-stage refusal (both have separate regression coverage).
    let fixture_hash = xampp_toolbox::hash::sha256_file(&stage.join("php/php.exe")).unwrap();
    std::fs::write(
        work.join("known-releases.json"),
        serde_json::to_vec(&vec![xampp_toolbox::release::XamppRelease {
            version: "fixture".into(),
            zip_name: "fixture-not-downloaded.zip".into(),
            download_url: "https://invalid.example/fixture-not-downloaded.zip".into(),
            expected_sha256: fixture_hash.clone(),
            zip_size_bytes: None,
        }])
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        stage
            .parent()
            .unwrap()
            .join(xampp_toolbox::stage::STAGE_MARKER),
        serde_json::to_vec(&xampp_toolbox::stage::StageMarker {
            version: "fixture".into(),
            archive_sha256: fixture_hash,
            entries: 1,
            completed_at: chrono::Utc::now(),
        })
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        work.join("wordpress-rollout-catalog.json"),
        r#"{"sites":{"site":{"database":"review_fixture","mysql_user":"fixture_site"}}}"#,
    )
    .unwrap();
    let mut run = AutopilotRun::new(AutopilotInputs {
        work_root: work.clone(),
        production_root: source.clone(),
        rollback_root: root.join("rollback"),
        staged_version: "fixture".into(),
        archive_path: None,
        databases: vec![],
        exclude_databases: vec![],
        allow_partial_backup: false,
        wordpress_sites: vec!["site".into()],
        preserve_acls: false,
        keep_test_stack_running: false,
        rollback_on_http_regression: true,
        extra_health_urls: vec![],
        accept_weak_baseline: false,
        carry_mailpit_messages: false,
    });
    for record in &mut run.tasks {
        if record.task == PrepareTask::BackupDatabases {
            record.status = TaskStatus::Done;
            record.output = serde_json::json!({"backup_dir":backup});
        }
    }
    RealExecutor
        .execute(PrepareTask::AssembleTestSites, &run, &Secrets::default())
        .unwrap();
    assert!(
        !stage.join("htdocs/site/wp-config.php").exists(),
        "unisolated site must not be served"
    );
    RealExecutor
        .execute(PrepareTask::WordPressRehearsal, &run, &Secrets::default())
        .unwrap();
    RealExecutor
        .execute(PrepareTask::WordPressRehearsal, &run, &Secrets::default())
        .unwrap();
    let site_config = std::fs::read_to_string(stage.join("htdocs/site/wp-config.php")).unwrap();
    assert!(site_config.contains("127.0.0.1:3307"));
    assert!(!site_config.contains("source-fixture-secret"));
    let apache = stage.join("apache").to_string_lossy().replace('\\', "/");
    let php = stage.join("php").to_string_lossy().replace('\\', "/");
    let htdocs = stage.join("htdocs").to_string_lossy().replace('\\', "/");
    std::fs::create_dir_all(stage.join("apache/conf")).unwrap();
    std::fs::copy(
        vendor.join("apache/conf/mime.types"),
        stage.join("apache/conf/mime.types"),
    )
    .unwrap();
    std::fs::write(
        stage.join("php/php.ini"),
        format!("extension_dir=\"{php}/ext\"\nextension=mysqli\nlog_errors=Off\n"),
    )
    .unwrap();
    std::fs::write(
        stage.join("apache/conf/httpd.conf"),
        format!(
            r#"
ServerRoot "{apache}"
Listen 127.0.0.1:8080
ServerName localhost:8080
LoadModule authz_core_module modules/mod_authz_core.so
LoadModule authz_host_module modules/mod_authz_host.so
LoadModule dir_module modules/mod_dir.so
LoadModule mime_module modules/mod_mime.so
LoadFile "{php}/php8ts.dll"
LoadModule php_module "{php}/php8apache2_4.dll"
PHPIniDir "{php}"
TypesConfig conf/mime.types
DocumentRoot "{htdocs}"
<Directory "{htdocs}">
  Require all granted
  AllowOverride None
  DirectoryIndex index.php
</Directory>
<FilesMatch "\.php$">
  SetHandler application/x-httpd-php
</FilesMatch>
ErrorLog "{apache}/fixture-error.log"
PidFile "{apache}/fixture-runtime.pid"
"#
        ),
    )
    .unwrap();
    xampp_toolbox::apache_smoke::apache_smoke_test(&work, "fixture").unwrap();
    xampp_toolbox::apache_smoke::start_test_apache(&work, "fixture").unwrap();
    let body = reqwest::blocking::get("http://127.0.0.1:8080/site/")
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .unwrap();
    assert_eq!(
        body.trim(),
        "fixture hello",
        "served fixture must read its isolated database"
    );
    xampp_toolbox::apache_smoke::stop_test_apache(&work).unwrap();
    test_db::stop_test_database(&work, "fixture").unwrap();
    assert!(test_db::import_valid(&work, &backup));
    test_db::start_test_database(&work, "fixture").unwrap();
    assert_eq!(
        test_db::mysql_query(
            &work,
            "fixture",
            "SELECT body FROM review_fixture.messages;",
            None
        )
        .unwrap(),
        "fixture hello"
    );
    // The production-like source was never controlled by test shutdown.
    assert!(owned_source.matches());
    assert_eq!(
        sql(
            &client,
            source_port,
            Some("source-fixture-secret"),
            "SELECT body FROM review_fixture.messages;"
        ),
        "fixture hello"
    );
    test_db::stop_test_database(&work, "fixture").unwrap();
    // Exercise the real resume orchestrator after losing only the datadir,
    // with the backup and staged binaries still valid. It must rebuild and
    // invalidate the previous manual-test acknowledgement.
    std::fs::remove_dir_all(work.join("isolated-mariadb/data")).unwrap();
    run.inputs.keep_test_stack_running = true;
    run.tests_reviewed = true;
    for record in &mut run.tasks {
        if record.task == PrepareTask::PauseForManualTesting {
            break;
        }
        record.status = TaskStatus::Done;
    }
    std::fs::write(
        xampp_toolbox::autopilot::run_path(&work),
        serde_json::to_vec(&run).unwrap(),
    )
    .unwrap();
    let outcome =
        xampp_toolbox::autopilot::resume_prepare_with(&work, &Secrets::default(), &RealExecutor)
            .unwrap();
    assert_eq!(
        outcome,
        xampp_toolbox::autopilot::PrepareOutcome::PausedForTests
    );
    let resumed = xampp_toolbox::autopilot::load_run(&work).unwrap().unwrap();
    assert!(!resumed.tests_reviewed);
    assert!(test_db::import_valid(&work, &backup));
    assert_eq!(
        reqwest::blocking::get("http://127.0.0.1:8080/site/")
            .unwrap()
            .text()
            .unwrap()
            .trim(),
        "fixture hello"
    );
    xampp_toolbox::apache_smoke::stop_test_apache(&work).unwrap();
    test_db::stop_test_database(&work, "fixture").unwrap();
}
