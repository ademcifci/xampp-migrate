#![allow(clippy::disallowed_methods)]
//! Readiness probe: real error 1932, real repair result, confirmed exclusion,
//! and a fresh verified SQL backup. No production services or data are used.
//! Set XAMPP_TOOLBOX_TEST_VENDOR_ROOT to an extracted XAMPP vendor tree.
use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use xampp_toolbox::{
    autopilot::{RealRepairer, Repairer},
    backup::{run_backup, BackupOptions},
    cutover_wizard::{CorruptDbAction, CorruptDbActionEntry},
    mariadb_update::{failed_exports, prepare::PreparedMarker},
};

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    work: PathBuf,
    port: u16,
    child: Option<Child>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}
impl Fixture {
    fn sql(&self, statement: &str) -> String {
        let output = Command::new(self.root.join("mysql/bin/mysql.exe"))
            .args([
                "--no-defaults",
                "--protocol=tcp",
                "--host=127.0.0.1",
                &format!("--port={}", self.port),
                "--user=root",
                "-N",
                "-B",
                "-e",
                statement,
            ])
            .env_remove("MYSQL_PWD")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().into()
    }
    fn backup(&self, excluded: Vec<String>) -> (PathBuf, xampp_toolbox::manifest::BackupManifest) {
        run_backup(BackupOptions {
            xampp_root: Some(self.root.clone()),
            work_root: self.work.clone(),
            databases: vec![],
            exclude_databases: excluded.clone(),
            skip_file_copy: true,
            db_password: None,
            allow_partial_exports: false,
            confirmed_corrupt_exclusions: excluded,
            include_mailpit_messages: false,
        })
        .unwrap()
    }
}

#[test]
#[ignore = "explicit copied vendor binaries; disposable loopback database only"]
fn real_corruption_repair_exclusion_and_verified_remaining_backup() {
    let vendor =
        PathBuf::from(std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT").expect("vendor root"));
    let base = std::env::temp_dir().join(format!(
        "xampp-readiness-exports-{:016x}",
        rand::random::<u64>()
    ));
    let root = base.join("xampp");
    let work = base.join("work");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut f = Fixture {
        base,
        root,
        work,
        port,
        child: None,
    };
    for relative in ["mysql/bin", "mysql/share"] {
        for entry in walkdir::WalkDir::new(vendor.join(relative)) {
            let entry = entry.unwrap();
            let to = f
                .root
                .join(relative)
                .join(entry.path().strip_prefix(vendor.join(relative)).unwrap());
            if entry.file_type().is_dir() {
                std::fs::create_dir_all(&to).unwrap();
            } else {
                std::fs::copy(entry.path(), to).unwrap();
            }
        }
    }
    for dir in ["apache", "php", "htdocs", "work"] {
        std::fs::create_dir_all(f.root.join(dir)).unwrap();
    }
    let mysql = f.root.join("mysql");
    let data = mysql.join("data");
    let initialized = Command::new(mysql.join("bin/mysql_install_db.exe"))
        .arg(format!("--datadir={}", data.display()))
        .output()
        .unwrap();
    assert!(
        initialized.status.success(),
        "{}",
        String::from_utf8_lossy(&initialized.stderr)
    );
    let forward = |path: &Path| path.to_string_lossy().replace('\\', "/");
    let ini = mysql.join("bin/my.ini");
    std::fs::write(&ini, format!("[client]\nport={port}\n[mysqld]\nport={port}\nbind-address=127.0.0.1\nbasedir=\"{}\"\ndatadir=\"{}\"\nlog_error=\"{}/fixture-error.log\"\n", forward(&mysql), forward(&data), forward(&data))).unwrap();
    f.child = Some(
        Command::new(mysql.join("bin/mysqld.exe"))
            .arg(format!("--defaults-file={}", ini.display()))
            .arg("--console")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(45);
    while xampp_toolbox::ports::is_port_free(port) {
        assert!(Instant::now() < deadline, "fixture server start timed out");
        assert!(
            f.child.as_mut().unwrap().try_wait().unwrap().is_none(),
            "fixture server exited"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    f.sql("CREATE DATABASE healthy; CREATE TABLE healthy.messages(id INT PRIMARY KEY, body VARCHAR(40)) ENGINE=InnoDB; INSERT INTO healthy.messages VALUES (1,'preserved'); CREATE DATABASE broken; CREATE USER 'readiness_user'@'127.0.0.1' IDENTIFIED BY 'fixture-only-password'; GRANT SELECT ON healthy.* TO 'readiness_user'@'127.0.0.1';");
    // An orphan .frm has no InnoDB dictionary entry. Only this disposable
    // server is deliberately damaged, matching the VM's export error.
    std::fs::copy(
        data.join("healthy/messages.frm"),
        data.join("broken/orders.frm"),
    )
    .unwrap();
    let (failed_dir, failed) = f.backup(vec![]);
    let errors: Vec<_> = failed.databases.iter().filter(|d| !d.success).collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].name, "broken");
    assert!(errors[0]
        .error
        .as_deref()
        .unwrap()
        .contains("doesn't exist in engine"));
    assert!(failed
        .databases
        .iter()
        .any(|d| d.name == "mysql" && d.success));

    // Seed the same preparation-bound evidence the switch records after
    // run_backup; the switch's production SCM/swap path isn't exercised.
    let marker = PreparedMarker {
        rehearsal_safety_version: 1,
        version: "10.11.19".into(),
        from_version: "10.4.32".into(),
        install_root: f.root.clone(),
        prepared_dir: f.work.join("unused-prepared"),
        source_my_ini_sha256: String::new(),
        inventory_file: f.work.join("unused-inventory"),
        ini_changes: vec![],
        carried_over: vec![],
        carried_source_hashes: Some(Default::default()),
        rehearsal: Default::default(),
        estimated_downtime_seconds: 0,
        ready: true,
        findings: vec![],
        prepared_at: chrono::Utc::now(),
    };
    let marker_file = xampp_toolbox::mariadb_update::prepare::marker_path(&f.work, &marker.version);
    std::fs::create_dir_all(marker_file.parent().unwrap()).unwrap();
    std::fs::write(marker_file, serde_json::to_vec(&marker).unwrap()).unwrap();
    std::fs::write(
        f.work.join("mariadb-failed-exports.json"),
        serde_json::to_vec(&serde_json::json!({
            "root": f.root, "version": marker.version, "prepared_at": marker.prepared_at,
            "backup_dir": failed_dir, "excluded": [],
        }))
        .unwrap(),
    )
    .unwrap();
    let view = failed_exports::failed_exports(&f.root, &f.work, &marker.version)
        .unwrap()
        .unwrap();
    assert_eq!(view.items.len(), 1);
    assert!(view.items[0].can_repair);
    // Exercise the shared real repair tool against fixture data. Typed-folder
    // elevation enforcement is tested separately; this calls the repairer.
    let attempt = RealRepairer.repair(&f.root, &f.work, "broken", None, false);
    assert!(
        attempt
            .safety_copy
            .as_ref()
            .is_some_and(|dir| dir.join("COPY-INFO.txt").is_file()),
        "a repair of damaged tables keeps a copy of the files first"
    );
    let remaining_damage = attempt.result.unwrap();
    assert!(
        remaining_damage.is_some(),
        "an orphan InnoDB table must not be claimed repaired"
    );
    println!(
        "real repair correctly reported remaining damage: {}",
        remaining_damage.unwrap()
    );
    let report = failed_exports::resolve_with(
        failed_exports::ResolveOptions {
            root: &f.root,
            work: &f.work,
            version: &marker.version,
            backup_dir: &failed_dir,
            authorization: None,
            password: None,
        },
        vec![CorruptDbActionEntry {
            name: "broken".into(),
            action: CorruptDbAction::Exclude,
            allow_unverified_server: false,
        }],
        &RealRepairer,
    )
    .unwrap();
    assert_eq!(report.excluded, ["broken"]);
    let reloaded = failed_exports::failed_exports(&f.root, &f.work, &marker.version)
        .unwrap()
        .unwrap();
    assert!(reloaded.items.is_empty());
    assert_eq!(reloaded.excluded, ["broken"]);
    let (backup_dir, backup) = f.backup(reloaded.excluded);
    assert!(backup.is_complete());
    assert_eq!(
        backup.scope,
        xampp_toolbox::manifest::BackupScope::FullExceptConfirmedCorrupt
    );
    assert_eq!(backup.excluded_databases, ["broken"]);
    assert!(!backup.databases.iter().any(|d| d.name == "broken"));
    for name in ["healthy", "mysql"] {
        assert!(backup.databases.iter().any(|d| d.name == name && d.success));
    }
    let verified = xampp_toolbox::verify::verify_backup(&backup_dir);
    assert!(
        verified.integrity_ok && verified.errors.is_empty(),
        "{verified:?}"
    );
    let mysql_dump = backup.databases.iter().find(|d| d.name == "mysql").unwrap();
    assert!(
        std::fs::read_to_string(backup_dir.join(&mysql_dump.sql_file))
            .unwrap()
            .contains("readiness_user")
    );
    assert_eq!(f.sql("SELECT body FROM healthy.messages"), "preserved");
    println!("confirmed exclusion persisted; remaining SQL including accounts/grants exported and verified; healthy data preserved");
}
