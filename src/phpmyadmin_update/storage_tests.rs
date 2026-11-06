use super::*;
use std::{path::PathBuf, sync::atomic::Ordering};

struct Fixture {
    base: PathBuf,
    root: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let base =
            std::env::temp_dir().join(format!("xampp-pma-storage-{:016x}", rand::random::<u64>()));
        let root = base.join("install");
        std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        std::fs::write(
            root.join("mysql/bin/my.ini"),
            "[mysqld]\nport=3319\nbind-address=127.0.0.1\n",
        )
        .unwrap();
        Self { base, root }
    }
    fn config(&self, extra: &str) -> Config {
        Config::parse(&format!("<?php $cfg['Servers'][1]['pmadb']='phpmyadmin'; $cfg['Servers'][1]['port']=3319; {extra}")).unwrap()
    }
    fn required() -> BTreeSet<String> {
        BTreeSet::from(["pma__bookmark".into(), "pma__relation".into()])
    }
    fn plan(&self, extra: &str) -> Plan {
        plan(&self.root, &self.config(extra), &Self::required(), None)
            .unwrap()
            .unwrap()
    }
    fn prepared(&self, config: &str) -> PathBuf {
        use crate::file_inventory::FileInventory;
        for directory in ["apache", "php", "htdocs", "phpMyAdmin"] {
            std::fs::create_dir_all(self.root.join(directory)).unwrap();
        }
        let work = self.base.join("work");
        std::fs::create_dir_all(work.join("phpmyadmin-downloads")).unwrap();
        let archive = work.join("phpmyadmin-downloads/phpMyAdmin-5.2.3-all-languages.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        for (name, text) in [
            ("index.php", "<?php"),
            ("package.json", r#"{"version":"5.2.3"}"#),
            ("vendor/autoload.php", "<?php"),
            ("libraries/test.php", "<?php"),
            (
                "sql/create_tables.sql",
                "CREATE TABLE pma__bookmark (id INT); CREATE TABLE pma__relation (id INT);",
            ),
        ] {
            zip.start_file(format!("phpMyAdmin-5.2.3-all-languages/{name}"), options)
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let pin = artifact::PinnedRelease {
            release: super::super::release::Release {
                version: "5.2.3".into(),
                php_versions: ">=7.2,<8.4".into(),
                mysql_versions: ">=5.5".into(),
                date: "2025-10-08".into(),
            },
            zip_name: artifact::archive_name("5.2.3").unwrap(),
            download_url:
                "https://files.phpmyadmin.net/phpMyAdmin/5.2.3/phpMyAdmin-5.2.3-all-languages.zip"
                    .into(),
            expected_sha256: crate::hash::sha256_file(&archive).unwrap(),
            archive_bytes: std::fs::metadata(&archive).unwrap().len(),
            pinned_at: chrono::Utc::now(),
        };
        std::fs::write(
            work.join("known-phpmyadmin-releases.json"),
            serde_json::to_vec(&vec![pin.clone()]).unwrap(),
        )
        .unwrap();
        let raw = artifact::download_with_mode(&work, "5.2.3", true).unwrap();
        let prepared = work.join("phpmyadmin-prepared/phpMyAdmin-5.2.3");
        crate::php_update::prepare::copy_tree(&raw.extracted_dir, &prepared).unwrap();
        std::fs::write(prepared.join("config.inc.php"), config).unwrap();
        std::fs::write(self.root.join("phpMyAdmin/config.inc.php"), config).unwrap();
        let marker = prepare::PreparedMarker {
            schema_version: 1,
            xampp_root: self.root.clone(),
            prepared_dir: prepared.clone(),
            from_version: "5.2.1".into(),
            target_version: "5.2.3".into(),
            archive_sha256: pin.expected_sha256,
            source_files: FileInventory::capture(&self.root.join("phpMyAdmin")).unwrap(),
            prepared_files: FileInventory::capture(&prepared).unwrap(),
            ready_to_switch: false,
            website_php: "8.2.12".into(),
            unsupported_php_confirmed: false,
            validation_eligible: true,
        };
        std::fs::write(
            work.join("phpmyadmin-prepared/phpMyAdmin-5.2.3.prepared.json"),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        work
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}
fn reply(states: &[&str]) -> ProbeReply {
    ProbeReply {
        ok: true,
        php_version: "8.2.12".into(),
        version: Some("10.4.32-MariaDB".into()),
        skip_name_resolve: Some(false),
        tables: states.iter().map(|s| (*s).into()).collect(),
        table_error_codes: Vec::new(),
        wrong_server: false,
    }
}

#[test]
fn the_probe_must_find_this_installs_server_before_reading_any_table() {
    let f = Fixture::new();
    // The expected data folder goes to the probe with the request.
    let plan =
        f.plan("$cfg['Servers'][1]['controluser']='pma'; $cfg['Servers'][1]['controlpass']='p';");
    assert_eq!(
        plan.request.data_dir,
        f.root.join("mysql").join("data").to_string_lossy()
    );
    let input = serde_json::to_value(&plan.request).unwrap();
    assert_eq!(input["data_dir"], plan.request.data_dir.as_str());
    // The identity query comes before the first table read.
    let identity = PROBE
        .find("SELECT CURRENT_USER(), @@datadir, @@port, VERSION()")
        .unwrap();
    assert!(identity < PROBE.find("' LIMIT 0'").unwrap());
    assert!(identity < PROBE.find("foreach ($r['tables']").unwrap());
    // The probe's refusal parses as evidence and names the other server.
    let refused: ProbeReply = serde_json::from_str(
        r#"{"ok":false,"php_version":"8.2.12","version":null,"skip_name_resolve":null,"tables":[],"table_error_codes":[],"wrong_server":true}"#,
    )
    .unwrap();
    assert!(refused.wrong_server && refused.tables.is_empty());
    let message = wrong_server(
        "127.0.0.1",
        3319,
        "C:/x/mysql/data",
        "storage was not checked",
    )
    .to_string();
    assert!(
        message.contains("the database answering on 127.0.0.1:3319 is not this XAMPP's MariaDB")
            && message.contains("storage was not checked"),
        "{message}"
    );
}
fn evaluate_fixture(plan: &Plan, reply: ProbeReply) -> Result<StorageReport> {
    evaluate("5.2.3", "8.2.12", ">=5.5", plan, reply)
}

#[test]
fn custom_table_mapping_and_control_credentials_are_used_without_serializing_them_in_reports() {
    let f = Fixture::new();
    let plan = f.plan("$cfg['Servers'][1]['controluser']='SECRET_USER'; $cfg['Servers'][1]['controlpass']='SECRET_PASS'; $cfg['Servers'][1]['bookmarktable']='custom`bookmark';");
    assert_eq!(plan.request.user, "SECRET_USER");
    assert_eq!(plan.request.password, "SECRET_PASS");
    assert_eq!(plan.request.tables, ["custom`bookmark", "pma__relation"]);
    assert_eq!(plan.inactive, ["relation"]);
    let report = evaluate_fixture(&plan, reply(&["ok", "ok"])).unwrap();
    assert!(report.storage_checked && report.storage_passed && report.control_user_checked);
    assert!(!report.ready_to_switch);
    assert_eq!(report.checked_tables, 2);
    let json = serde_json::to_string(&report).unwrap();
    for secret in ["SECRET_USER", "SECRET_PASS", "custom`bookmark"] {
        assert!(!json.contains(secret));
    }
}

#[test]
fn no_control_account_requires_known_fallback_credentials_and_does_not_guess_blank_root_passwords()
{
    let f = Fixture::new();
    let config = f.config("");
    assert!(plan(&f.root, &config, &Fixture::required(), None)
        .unwrap()
        .is_none());
    let fallback = plan(&f.root, &config, &Fixture::required(), Some("ROOT_SECRET"))
        .unwrap()
        .unwrap();
    assert_eq!(fallback.request.user, "root");
    assert_eq!(fallback.request.password, "ROOT_SECRET");
    assert!(!fallback.control);
    let config_auth = f.plan("$cfg['Servers'][1]['auth_type']='config'; $cfg['Servers'][1]['user']='configured'; $cfg['Servers'][1]['password']='CONFIG_SECRET';");
    assert_eq!(config_auth.request.user, "configured");
    assert_eq!(config_auth.request.password, "CONFIG_SECRET");
    let report = evaluate_fixture(&config_auth, reply(&["ok", "ok"])).unwrap();
    assert!(report.storage_passed && !report.control_user_checked);
}

#[test]
fn remote_custom_socket_tls_wrong_endpoint_and_nonliteral_settings_are_refused_before_connection() {
    let f = Fixture::new();
    for extra in [
        "$cfg['Servers'][1]['host']='remote.example';",
        "$cfg['Servers'][1]['controlhost']='remote.example';",
        "$cfg['Servers'][1]['controlport']=3320;",
        "$cfg['Servers'][1]['socket']='socket';",
        "$cfg['Servers'][1]['connect_type']='socket';",
        "$cfg['Servers'][1]['ssl']=true;",
        "$cfg['Servers'][1]['ssl_ca']='SECRET_PATH';",
        "$cfg['Servers'][1]['controluser']=true;",
        "$cfg['Servers'][1]['bookmarktable']=false;",
        "$cfg['Servers'][1]['controlport']='invalid';",
    ] {
        let result = plan(
            &f.root,
            &f.config(extra),
            &Fixture::required(),
            Some("SECRET_PASS"),
        );
        assert!(result.is_err(), "accepted {extra}");
        let error = result.err().unwrap().to_string();
        assert!(!error.contains("SECRET"));
    }
    for ini in [
        "!include SECRET_PATH\n",
        "[mariadbd-11.4]\nport=3319\n",
        "[mysqld]\nport=bad\n",
        "[mysqld]\nport=3319\nbind-address=other.example\n",
    ] {
        std::fs::write(f.root.join("mysql/bin/my.ini"), ini).unwrap();
        assert!(plan(
            &f.root,
            &f.config(""),
            &Fixture::required(),
            Some("SECRET_PASS")
        )
        .is_err());
    }
}

#[test]
fn missing_tables_and_permission_failures_are_distinct_and_never_ready() {
    let f = Fixture::new();
    let plan = f.plan("$cfg['Servers'][1]['controluser']='pma';");
    let report = evaluate_fixture(&plan, reply(&["missing", "denied"])).unwrap();
    assert!(report.storage_checked && !report.storage_passed && !report.ready_to_switch);
    assert_eq!(report.missing_tables, ["pma__bookmark"]);
    assert_eq!(report.unreadable_tables, ["pma__relation"]);
    let mut failed = reply(&[]);
    failed.ok = false;
    let report = evaluate_fixture(&plan, failed).unwrap();
    assert!(!report.storage_checked && !report.storage_passed && !report.control_user_checked);
}

#[test]
fn table_error_codes_are_preserved_without_raw_messages_and_cannot_make_failed_checks_pass() {
    let f = Fixture::new();
    let plan = f.plan("$cfg['Servers'][1]['controluser']='fixture-control';");
    for code in [1142, 1143, 1932, 1812, 1194] {
        let mut evidence = reply(&["ok", "denied"]);
        evidence.table_error_codes = vec![None, Some(code)];
        let report = evaluate_fixture(&plan, evidence).unwrap();
        assert!(!report.storage_passed);
        assert_eq!(report.table_error_codes.get("pma__relation"), Some(&code));
        assert!(report
            .findings
            .iter()
            .any(|f| f.message.contains(&format!("Database error codes: {code}"))));
    }
    for codes in [
        vec![Some(1142), None],
        vec![None, Some(1146)],
        vec![None, Some(0)],
        vec![None],
    ] {
        let mut evidence = reply(&["ok", "denied"]);
        evidence.table_error_codes = codes;
        assert!(evaluate_fixture(&plan, evidence).is_err());
    }
}

#[test]
fn malformed_evidence_wrong_php_unknown_tables_or_database_range_cannot_pass() {
    let f = Fixture::new();
    let plan = f.plan("$cfg['Servers'][1]['controluser']='pma';");
    assert!(evaluate_fixture(&plan, reply(&["ok"])).is_err());
    assert!(evaluate_fixture(&plan, reply(&["unknown", "ok"])).is_err());
    let mut wrong_php = reply(&["ok", "ok"]);
    wrong_php.php_version = "8.3.0".into();
    assert!(evaluate_fixture(&plan, wrong_php).is_err());
    for range in ["", "unknown", ">=11.0"] {
        let report = evaluate("5.2.3", "8.2.12", range, &plan, reply(&["ok", "ok"])).unwrap();
        assert!(!report.storage_passed);
    }
    let mut prefixed = reply(&["ok", "ok"]);
    prefixed.version = Some("5.5.5-10.4.32-MariaDB".into());
    assert_eq!(
        evaluate_fixture(&plan, prefixed)
            .unwrap()
            .database_version
            .as_deref(),
        Some("10.4.32")
    );
    assert!(super::plan(
        &f.root,
        &f.config(""),
        &BTreeSet::from(["pma__unknown".into()]),
        Some("root")
    )
    .is_err());
}

#[test]
fn fixed_probe_only_queries_select_and_never_emits_raw_server_errors_or_credentials() {
    let calls = regex::Regex::new(r"\$db->query\('([^']+)'").unwrap();
    let queries: Vec<_> = calls
        .captures_iter(PROBE)
        .map(|c| c[1].to_owned())
        .collect();
    assert_eq!(queries.len(), 3);
    assert!(queries.iter().all(|q| q.starts_with("SELECT ")));
    assert!(PROBE.contains("' LIMIT 0'"));
    assert!(PROBE.contains("str_replace('`', '``', $name)"));
    assert!(
        !PROBE.contains("getMessage") && !PROBE.contains("include") && !PROBE.contains("require")
    );
}

#[test]
fn public_check_uses_offline_preparation_and_skips_without_connecting_when_storage_or_credentials_are_absent(
) {
    for configured in [false, true] {
        let f = Fixture::new();
        let text = if configured {
            "<?php $cfg['Servers'][1]['pmadb']='phpmyadmin'; $cfg['Servers'][1]['port']=3319;"
        } else {
            "<?php $cfg['Servers'][1]['pmadb']='';"
        };
        let work = f.prepared(text);
        let source = crate::file_inventory::FileInventory::capture(&f.root).unwrap();
        let report = check(StorageOptions {
            xampp_root: Some(&f.root),
            work_root: &work,
            version: "5.2.3",
            root_password: None,
        })
        .unwrap();
        assert_eq!(report.storage_configured, configured);
        assert_eq!(report.storage_passed, !configured);
        assert_eq!(report.storage_checked, !configured);
        assert!(!report.control_user_checked && !report.ready_to_switch);
        assert!(!work.join("phpmyadmin-probes").exists());
        source.verify(&f.root).unwrap();
        // No executable exists in this fixture: accidental execution or a
        // guessed root connection would have made the check fail above.
        let report_path = work.join("reports/phpmyadmin-storage-check.json");
        assert!(report_path.is_file());
        std::fs::write(f.root.join("phpMyAdmin/config.inc.php"), "drift").unwrap();
        assert!(check(StorageOptions {
            xampp_root: Some(&f.root),
            work_root: &work,
            version: "5.2.3",
            root_password: None
        })
        .is_err());
        assert!(
            !report_path.exists(),
            "failed retries must clear previous evidence"
        );
    }
}

fn powershell(script: &str) -> Command {
    let mut command = crate::platform::command("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-Command", script]);
    command
}

#[test]
fn process_runner_keeps_passwords_off_arguments_and_handles_stderr_limits_and_cancellation() {
    // The worker reports only the size; private input is neither returned nor
    // placed on the command line. No database process is involved.
    let output = run_bounded(
        &mut powershell("$s=[Console]::In.ReadToEnd(); [Console]::Out.Write($s.Length)"),
        b"SECRET_PASS".to_vec(),
        Duration::from_secs(15),
    )
    .unwrap();
    assert_eq!(String::from_utf8(output).unwrap(), "11");
    for script in [
        "[Console]::Error.Write('SECRET_PASS')",
        "[Console]::Out.Write('SECRET_PASS'); exit 1",
        "[Console]::Out.Write(('x' * 1048577))",
    ] {
        let error = run_bounded(&mut powershell(script), vec![], Duration::from_secs(15))
            .err()
            .unwrap()
            .to_string();
        assert!(!error.contains("SECRET_PASS"));
    }
    let error = run_bounded(
        &mut powershell("Start-Sleep -Seconds 20"),
        vec![],
        Duration::from_millis(100),
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("timed out"));
    let ctrl = crate::jobs::JobControl::default();
    let flag = ctrl.cancel_flag();
    let cancel = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        flag.store(true, Ordering::SeqCst);
    });
    crate::jobs::with_job(ctrl, || {
        assert!(matches!(
            run_bounded(
                &mut powershell("Start-Sleep -Seconds 20"),
                vec![],
                Duration::from_secs(15)
            ),
            Err(MigrateError::Cancelled)
        ));
    });
    cancel.join().unwrap();
}

#[test]
#[ignore = "requires XAMPP_TOOLBOX_TEST_VENDOR_ROOT; copies binaries/stock backup into disposable folders, never connects to vendor databases"]
fn real_php_storage_probe_qualifies_select_missing_denied_and_bad_credentials_on_a_disposable_database(
) {
    use crate::file_inventory::FileInventory;
    let vendor = PathBuf::from(
        std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT").expect("set the vendor root explicitly"),
    );
    let f = Fixture::new();
    let work = f.base.join("work");
    let copied = ["php", "mysql/bin", "mysql/share", "mysql/backup"];
    // Read source programs/templates only. Never copy or open mysql/data.
    let before: Vec<_> = copied
        .iter()
        .map(|p| FileInventory::capture(&vendor.join(p)).unwrap())
        .collect();
    for relative in copied {
        let destination = if relative == "mysql/backup" {
            f.root.join("mysql/data")
        } else {
            f.root.join(relative)
        };
        crate::php_update::prepare::copy_tree(&vendor.join(relative), &destination).unwrap();
    }
    std::fs::create_dir_all(f.base.join("tmp")).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let conf = f.root.join("mysql/bin/my.ini");
    let forward = |p: &Path| p.to_string_lossy().replace('\\', "/");
    std::fs::write(&conf, format!("[mysqld]\nbasedir=\"{}\"\ndatadir=\"{}\"\ntmpdir=\"{}\"\nlog-error=\"{}\"\npid-file=\"{}\"\nport={port}\nbind-address=127.0.0.1\nskip-name-resolve\ninnodb_buffer_pool_size=32M\n", forward(&f.root.join("mysql")), forward(&f.root.join("mysql/data")), forward(&f.base.join("tmp")), forward(&f.base.join("database.log")), forward(&f.base.join("database.pid")))).unwrap();
    struct Database(std::process::Child);
    impl Drop for Database {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let exe = f.root.join("mysql/bin/mysqld.exe");
    let mut database = Database(
        crate::platform::command(&exe)
            .arg(format!("--defaults-file={}", conf.display()))
            .arg("--console")
            .current_dir(f.root.join("mysql/bin"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let owned = crate::owned_process::OwnedProcess::capture(database.0.id(), &exe, &conf).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while crate::ports::is_port_free(port) && Instant::now() < deadline {
        assert!(
            database.0.try_wait().unwrap().is_none(),
            "disposable database exited at startup"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        owned.owns_port(port),
        "the disposable database does not own its test listener"
    );
    let sql = |query: &str| {
        assert!(owned.owns_port(port));
        let mut client = crate::platform::command(f.root.join("mysql/bin/mysql.exe"));
        client
            .args([
                "--no-defaults",
                "--protocol=tcp",
                "--host=127.0.0.1",
                &format!("--port={port}"),
                "--user=root",
                "-N",
                "-B",
            ])
            .env_remove("MYSQL_PWD")
            .current_dir(&f.base);
        run_bounded(
            &mut client,
            query.as_bytes().to_vec(),
            Duration::from_secs(15),
        )
        .unwrap()
    };
    let password = "fixture space#quote'\"back\\slash";
    // SET PASSWORD requires a quoted literal, rather than a hex expression.
    let sql_password = password.replace('\\', "\\\\").replace('\'', "''");
    sql(&format!("CREATE DATABASE phpmyadmin_fixture; CREATE TABLE phpmyadmin_fixture.custom_bookmark (id INT); INSERT INTO phpmyadmin_fixture.custom_bookmark VALUES (7); CREATE TABLE phpmyadmin_fixture.pma__relation (id INT); CREATE USER 'pma_fixture'@'127.0.0.1' IDENTIFIED BY 'initial'; SET PASSWORD FOR 'pma_fixture'@'127.0.0.1'=PASSWORD('{sql_password}'); GRANT SELECT ON phpmyadmin_fixture.* TO 'pma_fixture'@'127.0.0.1';"));
    let escaped = password.replace('\\', "\\\\").replace('\'', "\\'");
    let config = Config::parse(&format!("<?php $cfg['Servers'][1]['pmadb']='phpmyadmin_fixture'; $cfg['Servers'][1]['port']={port}; $cfg['Servers'][1]['controluser']='pma_fixture'; $cfg['Servers'][1]['controlpass']='{escaped}'; $cfg['Servers'][1]['bookmarktable']='custom_bookmark'; $cfg['Servers'][1]['relation']='pma__relation';")).unwrap();
    let mut plan = plan(&f.root, &config, &Fixture::required(), None)
        .unwrap()
        .unwrap();
    let php_version = String::from_utf8(
        run_bounded(
            crate::platform::command(f.root.join("php/php.exe")).args([
                "-n",
                "-r",
                "echo PHP_VERSION;",
            ]),
            vec![],
            Duration::from_secs(15),
        )
        .unwrap(),
    )
    .unwrap();
    let inventory = FileInventory::capture(&f.root.join("php")).unwrap();
    let run = |plan: &Plan| {
        assert!(owned.owns_port(port));
        let reply = run_probe(&f.root, &work, &plan.request).unwrap();
        evaluate("5.2.3", &php_version, ">=5.5", plan, reply).unwrap()
    };
    assert!(run(&plan).storage_passed);
    assert_eq!(
        sql("SELECT id FROM phpmyadmin_fixture.custom_bookmark;"),
        b"7\r\n"
    );
    sql("DROP TABLE phpmyadmin_fixture.pma__relation;");
    let missing = run(&plan);
    assert_eq!(missing.missing_tables, ["pma__relation"]);
    assert_eq!(missing.table_error_codes.get("pma__relation"), Some(&1146));
    sql("CREATE TABLE phpmyadmin_fixture.pma__relation (id INT); REVOKE SELECT ON phpmyadmin_fixture.* FROM 'pma_fixture'@'127.0.0.1'; GRANT SELECT ON phpmyadmin_fixture.custom_bookmark TO 'pma_fixture'@'127.0.0.1';");
    let denied = run(&plan);
    assert_eq!(denied.unreadable_tables, ["pma__relation"]);
    assert_eq!(denied.table_error_codes.get("pma__relation"), Some(&1142));
    // Exercise the actual fixed repair protocol against the owned disposable
    // server, including its matched account and custom storage database.
    let repair_request = super::super::storage_repair::Request {
        action: "grant",
        host: "127.0.0.1",
        port,
        data_dir: f.root.join("mysql/data").to_string_lossy().into_owned(),
        root_password: "",
        control_user: "pma_fixture",
        control_password: password,
        database: "phpmyadmin_fixture",
    };
    let repaired = super::super::storage_repair::run(&f.root, &work, &repair_request).unwrap();
    assert_eq!(repaired.state, "granted");
    let wrong_root = super::super::storage_repair::run(
        &f.root,
        &work,
        &super::super::storage_repair::Request {
            data_dir: repair_request.data_dir.clone(),
            root_password: "wrong-root-fixture",
            ..repair_request
        },
    )
    .unwrap();
    assert_eq!(wrong_root.state, "connect_failed");
    assert_eq!(wrong_root.error_code, Some(1045));
    let different_server = super::super::storage_repair::run(
        &f.root,
        &work,
        &super::super::storage_repair::Request {
            data_dir: f.base.join("different-data").to_string_lossy().into_owned(),
            ..repair_request
        },
    )
    .unwrap();
    assert_eq!(different_server.state, "refused");
    assert!(run(&plan).storage_passed);
    assert_eq!(
        sql(&format!(
            "SELECT COUNT(*) FROM mysql.db WHERE User='pma_fixture' AND HEX(Db)='{}';",
            hex::encode("phpmyadmin\\_fixture").to_uppercase()
        )),
        b"1\r\n",
        "database-level grant must escape underscore wildcards"
    );
    let rejected = super::super::storage_repair::run(
        &f.root,
        &work,
        &super::super::storage_repair::Request {
            data_dir: repair_request.data_dir.clone(),
            database: "mysql",
            ..repair_request
        },
    )
    .unwrap();
    assert_eq!(rejected.state, "refused");
    assert_eq!(
        sql("SELECT id FROM phpmyadmin_fixture.custom_bookmark;"),
        b"7\r\n"
    );
    plan.request.password = "wrong-fixture-password".into();
    let failed = run(&plan);
    assert!(!failed.storage_checked && !failed.storage_passed);
    let report = serde_json::to_string(&failed).unwrap();
    assert!(!report.contains("fixture space") && !report.contains("wrong-fixture-password"));
    super::super::storage_repair::qualify_offline_fixture(&f.root, &work, &repair_request, &owned);
    inventory.verify(&f.root.join("php")).unwrap();
    for (relative, inventory) in copied.iter().zip(before) {
        inventory.verify(&vendor.join(relative)).unwrap();
    }
    assert_eq!(
        std::fs::read_dir(work.join("phpmyadmin-probes"))
            .unwrap()
            .count(),
        0
    );
}
