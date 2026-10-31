//! Optional real end-to-end qualification. Vendor inputs are read only;
//! all processes, data, HTTP ports, credentials and swaps belong to this fixture.
use super::*;
use crate::{
    file_inventory::FileInventory,
    php_update::test_instance::{ApacheControl, InstanceApache},
};
use std::{
    path::{Path, PathBuf},
    process::{Child, Stdio},
    time::{Duration, Instant},
};
struct Fixture {
    base: PathBuf,
    instance: Option<InstanceApache>,
    database: Option<Child>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(apache) = &self.instance {
            let _ = apache.stop();
        }
        if let Some(db) = &mut self.database {
            let _ = db.kill();
            let _ = db.wait();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
#[ignore = "requires explicit XAMPP_TOOLBOX_TEST_VENDOR_ROOT plus official downloads; copies programs/templates only, never vendor data or services"]
fn complete_phpmyadmin_update_qualifies_real_apache_login_swap_crash_recovery_and_config_auth() {
    let vendor = PathBuf::from(
        std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT")
            .expect("set a vendor XAMPP tree explicitly"),
    );
    let base =
        std::env::temp_dir().join(format!("xampp-pma-complete-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&base).unwrap();
    let mut fixture = Fixture {
        base: base.clone(),
        instance: None,
        database: None,
    };
    let root = base.join("install");
    let work = base.join("work");
    let inputs = [
        "php",
        "apache/bin",
        "apache/modules",
        "mysql/bin",
        "mysql/share",
        "mysql/backup",
    ];
    let before: Vec<_> = inputs
        .iter()
        .map(|p| FileInventory::capture(&vendor.join(p)).unwrap())
        .collect();
    assert_eq!(
        inventory::installed_version(&vendor).as_deref(),
        Some("5.2.1"),
        "this reproducible qualification uses a stock 5.2.1 vendor tree"
    );
    artifact::pin(&work, "5.2.3", true).unwrap();
    let port = free_port();
    let db_port = free_port();
    let validation_port = free_port();
    test_instance::create(&vendor, &root, &work, port, db_port).unwrap();
    let db = base.join("database");
    for path in ["bin", "share"] {
        crate::php_update::prepare::copy_tree(&vendor.join("mysql").join(path), &db.join(path))
            .unwrap();
    }
    crate::php_update::prepare::copy_tree(&vendor.join("mysql/backup"), &db.join("data")).unwrap();
    std::fs::create_dir(db.join("tmp")).unwrap();
    let fwd = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let conf = db.join("fixture.ini");
    std::fs::write(&conf, format!("[mysqld]\nbasedir=\"{}\"\ndatadir=\"{}\"\ntmpdir=\"{}\"\nlog-error=\"{}\"\npid-file=\"{}\"\nport={db_port}\nbind-address=127.0.0.1\nskip-name-resolve\ninnodb_buffer_pool_size=32M\n", fwd(&db), fwd(&db.join("data")), fwd(&db.join("tmp")), fwd(&db.join("error.log")), fwd(&db.join("pid")))).unwrap();
    fixture.database = Some(
        crate::platform::command(db.join("bin/mysqld.exe"))
            .arg(format!("--defaults-file={}", conf.display()))
            .arg("--console")
            .current_dir(&db)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let owned = crate::owned_process::OwnedProcess::capture(
        fixture.database.as_ref().unwrap().id(),
        &db.join("bin/mysqld.exe"),
        &conf,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while crate::ports::is_port_free(db_port) && Instant::now() < deadline {
        assert!(fixture
            .database
            .as_mut()
            .unwrap()
            .try_wait()
            .unwrap()
            .is_none());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(owned.owns_port(db_port));
    let mut client = crate::platform::command(db.join("bin/mysql.exe"));
    client
        .args([
            "--no-defaults",
            "--protocol=tcp",
            "--host=127.0.0.1",
            &format!("--port={db_port}"),
            "--user=root",
            "-N",
            "-B",
        ])
        .env_remove("MYSQL_PWD");
    storage::run_bounded(&mut client, b"SET PASSWORD=PASSWORD('fixture pass'); CREATE DATABASE untouched_fixture; CREATE TABLE untouched_fixture.messages (id INT); INSERT INTO untouched_fixture.messages VALUES (7);".to_vec(), Duration::from_secs(15)).unwrap();
    // Exercise warm opcache while retaining timestamp revalidation.
    if root.join("php/ext/php_opcache.dll").is_file() {
        let ini = std::fs::read_to_string(root.join("php/php.ini")).unwrap();
        std::fs::write(root.join("php/php.ini"), format!("{ini}\nzend_extension=opcache\nopcache.enable=1\nopcache.validate_timestamps=1\nopcache.revalidate_freq=1\n")).unwrap();
    }
    fixture.instance = InstanceApache::for_root(&root);
    fixture.instance.as_ref().unwrap().config_test().unwrap();
    fixture.instance.as_ref().unwrap().start().unwrap();
    let typed = root.to_string_lossy().into_owned();
    let validate = |password| {
        validate::validate(validate::ValidateOptions {
            xampp_root: Some(&root),
            work_root: &work,
            version: "5.2.3",
            password,
            port: validation_port,
            allow_skipped_login: false,
            acknowledge_schema_change: false,
        })
        .unwrap()
    };
    let prepare = || {
        prepare::prepare(prepare::PrepareOptions {
            xampp_root: Some(&root),
            work_root: &work,
            version: "5.2.3",
            offline: true,
            fix_cookie_secret: false,
            fix_cookie_auth: false,
            fix_retired_settings: false,
            allow_unsupported_php: false,
        })
        .unwrap()
    };
    let run_switch = |password| {
        switch::switch(switch::SwitchOptions {
            xampp_root: Some(&root),
            work_root: &work,
            version: "5.2.3",
            typed_path: &typed,
            allow_production_writes: false,
            auto_rollback: true,
            password,
        })
    };
    let report = prepare();
    assert!(report.files_prepared);
    web_check::check(web_check::WebCheckOptions {
        xampp_root: Some(&root),
        work_root: &work,
        version: "5.2.3",
        port: validation_port,
    })
    .unwrap();
    assert!(validate(Some("fixture pass")).ready_to_switch);
    assert!(switch::status(Some(&root), &work)
        .unwrap()
        .ready_versions
        .contains(&"5.2.3".into()));
    let autoload = report.prepared_dir.join("vendor/autoload.php");
    let original = std::fs::read(&autoload).unwrap();
    std::fs::remove_file(&autoload).unwrap();
    assert!(run_switch(Some("fixture pass")).is_err());
    assert!(!switch::journal_path(&work).exists());
    std::fs::write(&autoload, original).unwrap();
    let switched = run_switch(Some("fixture pass")).unwrap();
    assert_eq!(switched.outcome, "switched", "{:?}", switched.reason);
    // Simulate a completed rename whose subsequent journal write was lost.
    let mut journal = switched.journal;
    journal.step = switch::Step::OldMovePending;
    crate::component_swap::save_journal(&switch::journal_path(&work), &journal).unwrap();
    switch::rollback(&root, &work, &typed, false).unwrap();
    assert_eq!(
        inventory::installed_version(&root).as_deref(),
        Some("5.2.1")
    );
    switch::finalize(&root, &work, &typed, false, true).unwrap();
    eprintln!("Cookie login, swap and interrupted-journal recovery passed");
    // Approve missing tables only in the fixture's synthetic database. The
    // unrelated messages table must remain intact across these additions.
    let config_path = root.join("phpMyAdmin/config.inc.php");
    let with_storage = config::rewrite(
        &std::fs::read_to_string(&config_path).unwrap(),
        &[(
            true,
            "pmadb",
            config::Literal::Text("untouched_fixture".into()),
        )],
    )
    .unwrap();
    std::fs::write(&config_path, &with_storage).unwrap();
    prepare();
    let missing = storage::check(storage::StorageOptions {
        xampp_root: Some(&root),
        work_root: &work,
        version: "5.2.3",
        root_password: Some("fixture pass"),
    })
    .unwrap();
    assert_eq!(missing.missing_tables.len(), 19);
    assert_eq!(missing.missing_table_sql.len(), 19);
    assert!(
        schema::create_missing(&root, &work, "5.2.3", &typed, false, Some("fixture pass"))
            .unwrap()
            .storage_passed
    );
    eprintln!("Explicit creation of 19 missing fixture storage tables passed");
    // Config auth uses the preserved account and no transient root password.
    let source_config = root.join("phpMyAdmin/config.inc.php");
    let config = config::rewrite(
        &std::fs::read_to_string(&source_config).unwrap(),
        &[
            (true, "auth_type", config::Literal::Text("config".into())),
            (true, "user", config::Literal::Text("root".into())),
            (
                true,
                "password",
                config::Literal::Text("fixture pass".into()),
            ),
        ],
    )
    .unwrap();
    std::fs::write(&source_config, &config).unwrap();
    prepare();
    assert!(validate(None).login_checked);
    let switched = run_switch(None).unwrap();
    assert_eq!(switched.outcome, "switched", "{:?}", switched.reason);
    assert_eq!(
        std::fs::read_to_string(root.join("phpMyAdmin/config.inc.php")).unwrap(),
        config
    );
    switch::finalize(&root, &work, &typed, false, true).unwrap();
    assert!(!switch::journal_path(&work).exists());
    for (relative, inventory) in inputs.iter().zip(before) {
        inventory.verify(&vendor.join(relative)).unwrap();
    }
}
