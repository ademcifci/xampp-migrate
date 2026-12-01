//! Explicit qualification: real disposable Windows services, actual inventory
//! cancellation and the production restart implementation. Preparation and the
//! cold snapshot are outside this focused test; no tree swap is permitted.
use super::*;
use crate::autopilot::{
    self, AutopilotInputs, AutopilotRun, CutoverExecutor, CutoverState, RealCutoverExecutor,
    RunState,
};
use crate::cutover_wizard::ensure_session;
use std::path::Path;
use std::{
    net::TcpListener,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
};

struct Fixture {
    base: PathBuf,
    apache: String,
    mysql: String,
    registered: Vec<String>,
}

impl Fixture {
    fn command(&self, program: &Path, args: &[&str]) {
        let output = crate::platform::command(program)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{} {args:?}: {} {}",
            program.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn start(&self, name: &str) {
        self.command(Path::new("sc.exe"), &["start", name]);
        wait_for_service_state(name, true, Duration::from_secs(60)).unwrap();
    }

    fn sql(&self, port: u16, query: &str) -> String {
        let output = Command::new(self.base.join("xampp/mysql/bin/mysql.exe"))
            .args([
                "--no-defaults",
                "--protocol=tcp",
                "--host=127.0.0.1",
                &format!("--port={port}"),
                "--user=root",
                "-N",
                "-B",
                "-e",
                query,
            ])
            .env_remove("MYSQL_PWD")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "fixture SQL: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().into()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for name in self.registered.iter().rev() {
            let _ = crate::platform::command("sc.exe")
                .args(["stop", name])
                .output();
            let _ = wait_for_service_state(name, false, Duration::from_secs(60));
            let output = crate::platform::command("sc.exe")
                .args(["delete", name])
                .output();
            eprintln!("Cleanup {name}: {output:?}");
        }
        // Keep logs/data for inspection; never remove a tree with a live service.
    }
}

struct Executor;
impl CutoverExecutor for Executor {
    fn check_ready(&self, run: &AutopilotRun) -> Result<()> {
        assert!(run
            .inputs
            .production_root
            .starts_with(std::env::current_dir().unwrap().join(".local-work")));
        Ok(())
    }
    fn check_access(&self, run: &AutopilotRun, ctx: &WizardContext) -> Result<()> {
        RealCutoverExecutor.check_access(run, ctx)
    }
    fn run_step(
        &self,
        step: WizardStepId,
        run: &AutopilotRun,
        _ctx: &WizardContext,
    ) -> Result<StepRunReport> {
        let session = ensure_session(&run.inputs.work_root)?;
        if step == WizardStepId::StopProductionServices {
            let (apache, mysql) =
                crate::services::resolve_production_services(&session.production_root)?;
            return run_stop_production(
                &session,
                false,
                true,
                &[
                    (&apache, Duration::from_secs(60)),
                    (&mysql, Duration::from_secs(60)),
                ],
            );
        }
        if step == WizardStepId::PromoteTree {
            crate::services::assert_production_mariadb_stopped_for_cutover(
                &session.work_root,
                &session.production_root,
            )?;
            let apache =
                crate::services::resolve_production_apache_service(&session.production_root)?;
            wait_for_service_state(&apache, false, Duration::from_secs(2))?;
            crate::file_inventory::FileInventory::htdocs_missing_from_preview(
                &session.production_root.join("htdocs"),
                &session.work_root.join("preview/htdocs"),
                12,
                10000,
            )?;
            panic!("qualification must cancel before any tree swap");
        }
        Ok(StepRunReport {
            step,
            summary: "qualification fixture preparation".into(),
            dry_run: false,
            skipped: false,
            report_path: None,
            planned_commands: vec![],
        })
    }
    fn point_of_no_return_passed(&self, run: &AutopilotRun) -> bool {
        RealCutoverExecutor.point_of_no_return_passed(run)
    }
    fn restart_production(&self, run: &AutopilotRun) -> Result<String> {
        RealCutoverExecutor.restart_production(run)
    }
    fn health_after_rollback(&self, _run: &AutopilotRun) -> Result<String> {
        panic!("qualification must not roll back or rename files")
    }
}

fn port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
#[ignore = "requires administrator token and XAMPP_TOOLBOX_TEST_VENDOR_ROOT; creates uniquely named disposable services"]
fn real_services_restart_after_cancelling_each_htdocs_hash_pass() {
    crate::elevation::require_elevated("Disposable cancellation qualification").unwrap();
    assert!(
        !crate::file_inventory::quick_htdocs_promote_check_requested(),
        "qualification requires full checking"
    );
    let vendor =
        PathBuf::from(std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT").expect("vendor tree"));
    let token = format!("{:016x}", rand::random::<u64>());
    let base = std::env::current_dir()
        .unwrap()
        .join(".local-work")
        .join(format!("cancel-live-{token}"));
    let root = base.join("xampp");
    let mut fixture = Fixture {
        base: base.clone(),
        apache: format!("XtbCancelApache{token}"),
        mysql: format!("XtbCancelMaria{token}"),
        registered: vec![],
    };
    std::fs::create_dir_all(&base).unwrap();
    for (from, to) in [
        ("apache/bin", "apache/bin"),
        ("apache/modules", "apache/modules"),
        ("mysql/bin", "mysql/bin"),
        ("mysql/share", "mysql/share"),
        ("mysql/backup", "mysql/data"),
    ] {
        crate::jobs::robocopy_mirror(
            &vendor.join(from),
            &root.join(to),
            &base.join(format!("copy-{}.log", from.replace('/', "-"))),
        )
        .unwrap();
    }
    for dir in ["apache/conf", "apache/logs", "htdocs", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let http_port = port();
    let db_port = port();
    assert_ne!(http_port, db_port);
    assert!(![80, 443, 3306, 3307, 8080].contains(&http_port));
    assert!(![80, 443, 3306, 3307, 8080].contains(&db_port));
    let forward = root.to_string_lossy().replace('\\', "/");
    let apache_conf = root.join("apache/conf/httpd.conf");
    std::fs::write(
        &apache_conf,
        format!(
            r#"ServerRoot "{forward}/apache"
Listen 127.0.0.1:{http_port}
ServerName localhost
LoadModule authz_core_module modules/mod_authz_core.so
DocumentRoot "{forward}/htdocs"
<Directory "{forward}/htdocs">
Require all granted
</Directory>
ErrorLog "{forward}/apache/logs/error.log"
PidFile "{forward}/apache/logs/httpd.pid"
"#
        ),
    )
    .unwrap();
    let my_ini = root.join("mysql/bin/my.ini");
    std::fs::write(&my_ini, format!("[client]\nport={db_port}\n[mysqld]\nbasedir=\"{forward}/mysql\"\ndatadir=\"{forward}/mysql/data\"\nport={db_port}\nbind-address=127.0.0.1\nskip-name-resolve\nlog-error=\"{forward}/mysql/data/fixture-error.log\"\n")).unwrap();
    std::fs::write(root.join("htdocs/probe.txt"), "cancel-qualification-ok").unwrap();
    for i in 0..4096 {
        std::fs::write(root.join(format!("htdocs/{i:04}.txt")), vec![b'a'; 1024]).unwrap();
    }
    let inventory = crate::file_inventory::FileInventory::capture(&root.join("htdocs")).unwrap();
    let original_id = crate::safety_io::directory_id(&root).unwrap();
    fixture.command(
        &root.join("apache/bin/httpd.exe"),
        &[
            "-k",
            "install",
            "-n",
            &fixture.apache,
            "-f",
            apache_conf.to_str().unwrap(),
        ],
    );
    fixture.registered.push(fixture.apache.clone());
    fixture.command(
        &root.join("mysql/bin/mysqld.exe"),
        &[
            "--install-manual",
            &fixture.mysql,
            &format!("--defaults-file={}", my_ini.display()),
        ],
    );
    fixture.registered.push(fixture.mysql.clone());
    fixture.start(&fixture.mysql);
    fixture.start(&fixture.apache);
    fixture.sql(db_port, "CREATE DATABASE cancellation_fixture; CREATE TABLE cancellation_fixture.probe (value VARCHAR(40)); INSERT INTO cancellation_fixture.probe VALUES ('original-row');");
    let http = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    for (pass, apache_running) in [(1, true), (2, true), (1, false)] {
        if !apache_running {
            fixture.command(Path::new("sc.exe"), &["stop", &fixture.apache]);
            wait_for_service_state(&fixture.apache, false, Duration::from_secs(60)).unwrap();
        }
        let work = base.join(format!("work-pass-{pass}-apache-{apache_running}"));
        crate::jobs::robocopy_mirror(
            &root.join("htdocs"),
            &work.join("preview/htdocs"),
            &base.join("preview-copy.log"),
        )
        .unwrap();
        let session = super::super::start_session(
            work.clone(),
            root.clone(),
            "fixture".into(),
            base.join("rollback"),
            false,
        )
        .unwrap();
        let auth = ProductionAuthorization::granted_for_test(&session);
        let mut run = AutopilotRun::new(AutopilotInputs {
            work_root: work.clone(),
            production_root: root.clone(),
            rollback_root: base.join("rollback"),
            staged_version: "fixture".into(),
            archive_path: None,
            databases: vec![],
            exclude_databases: vec![],
            allow_partial_backup: false,
            wordpress_sites: vec![],
            preserve_acls: false,
            keep_test_stack_running: false,
            rollback_on_http_regression: true,
            extra_health_urls: vec![],
            accept_weak_baseline: false,
            carry_mailpit_messages: false,
        });
        run.state = RunState::ReadyForReview;
        std::fs::write(
            autopilot::run_path(&work),
            serde_json::to_vec_pretty(&run).unwrap(),
        )
        .unwrap();
        let flag = Arc::new(OnceLock::<Arc<AtomicBool>>::new());
        let cancel = flag.clone();
        let messages = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = messages.clone();
        let ctrl = crate::jobs::JobControl::new(Some(Arc::new(move |message| {
            captured.lock().unwrap().push(message.into());
            println!("{message}");
            if message.starts_with(&format!("Checking site files, pass {pass} of 2")) {
                let cancel = cancel.get().unwrap().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(25));
                    cancel.store(true, Ordering::SeqCst);
                });
            }
        })));
        flag.set(ctrl.cancel_flag()).unwrap();
        let started = std::time::Instant::now();
        let result = crate::jobs::with_job(ctrl, || {
            autopilot::start_cutover_with(&work, Some(auth), None, false, true, &Executor)
        });
        assert!(matches!(result, Err(MigrateError::Cancelled)), "{result:?}");
        let run = autopilot::load_run(&work).unwrap().unwrap();
        assert_eq!(run.cutover.as_ref().unwrap().state, CutoverState::Cancelled);
        assert!(!run.cutover.as_ref().unwrap().point_of_no_return_passed);
        assert!(!base.join("rollback").exists());
        assert!(!work.join("cutover-wizard/promote-incomplete.json").exists());
        assert_eq!(crate::safety_io::directory_id(&root).unwrap(), original_id);
        inventory.verify(&root.join("htdocs")).unwrap();
        wait_for_service_state(&fixture.apache, apache_running, Duration::from_secs(10)).unwrap();
        wait_for_service_state(&fixture.mysql, true, Duration::from_secs(10)).unwrap();
        assert_eq!(
            fixture.sql(db_port, "SELECT value FROM cancellation_fixture.probe"),
            "original-row"
        );
        if apache_running {
            assert_eq!(
                http.get(format!("http://127.0.0.1:{http_port}/probe.txt"))
                    .send()
                    .unwrap()
                    .text()
                    .unwrap(),
                "cancel-qualification-ok"
            );
        } else {
            assert!(crate::ports::is_port_free(http_port));
        }
        let messages = messages.lock().unwrap();
        assert!(!messages
            .iter()
            .any(|m| m == SWAP_STARTING || m == MOVED_ASIDE));
        assert!(messages
            .iter()
            .any(|m| m.starts_with(&format!("Checking site files, pass {pass} of 2"))));
        let evidence = serde_json::json!({"pass": pass, "apache_was_running": apache_running, "elapsed_seconds": started.elapsed().as_secs_f64(), "http_port": http_port, "db_port": db_port, "state": "cancelled", "files_unchanged": true, "database_row_preserved": true, "original_directory_preserved": true, "service_states_restored": true});
        std::fs::write(
            work.join("qualification-result.json"),
            serde_json::to_vec_pretty(&evidence).unwrap(),
        )
        .unwrap();
        println!("QUALIFIED {evidence}");
    }
    println!(
        "Disposable cancellation qualification passed: {}",
        base.display()
    );
}
