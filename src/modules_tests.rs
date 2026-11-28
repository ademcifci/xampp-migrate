//! Safety regressions using fake actions and inventory; these tests never touch services.
use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct FakeService {
    calls: RefCell<Vec<&'static str>>,
    fail_at: Option<&'static str>,
}
impl FakeService {
    fn record(&self, step: &'static str) -> Result<()> {
        self.calls.borrow_mut().push(step);
        if self.fail_at == Some(step) {
            Err(MigrateError::GateBlocked(format!("{step} refused")))
        } else {
            Ok(())
        }
    }
}
impl ServiceAction for FakeService {
    fn preflight(&self, start: bool) -> Result<()> {
        self.record(if start { "check start" } else { "check stop" })
    }
    fn start(&self) -> Result<()> {
        self.record("start")
    }
    fn stop(&self) -> Result<()> {
        self.record("stop")
    }
}

#[test]
fn restart_checks_new_configuration_before_stopping_service() {
    let service = FakeService {
        fail_at: Some("check start"),
        ..Default::default()
    };
    let result = perform_service("restart", &service);
    assert!(result.is_err());
    assert_eq!(*service.calls.borrow(), ["check start"]);
}

#[test]
fn restart_refuses_if_stop_preflight_fails_without_mutation() {
    let service = FakeService {
        fail_at: Some("check stop"),
        ..Default::default()
    };
    assert!(perform_service("restart", &service).is_err());
    assert_eq!(*service.calls.borrow(), ["check start", "check stop"]);
}

#[test]
fn restart_stops_then_starts_only_after_both_checks() {
    let service = FakeService::default();
    perform_service("restart", &service).unwrap();
    assert_eq!(
        *service.calls.borrow(),
        ["check start", "check stop", "stop", "start"]
    );
}

#[test]
fn restart_does_not_start_after_stop_failure() {
    let service = FakeService {
        fail_at: Some("stop"),
        ..Default::default()
    };
    assert!(perform_service("restart", &service).is_err());
    assert_eq!(
        *service.calls.borrow(),
        ["check start", "check stop", "stop"]
    );
}

#[test]
fn invalid_action_does_not_touch_service() {
    let service = FakeService::default();
    assert!(perform_service("delete", &service).is_err());
    assert!(service.calls.borrow().is_empty());
}

#[test]
fn cancellation_before_mutation_leaves_service_untouched() {
    use std::sync::atomic::Ordering;
    let service = FakeService::default();
    let job = crate::jobs::JobControl::new(None);
    job.cancel_flag().store(true, Ordering::SeqCst);
    let result = crate::jobs::with_job(job, || perform_service("restart", &service));
    assert!(matches!(result, Err(MigrateError::Cancelled)));
    assert_eq!(*service.calls.borrow(), ["check start", "check stop"]);
}

fn fake_process(pid: u32, name: &str, path: Option<&str>) -> Process {
    Process {
        parent_pid: 0,
        pid,
        name: name.into(),
        path: path.map(PathBuf::from),
    }
}
fn allowed(paths: &[&str]) -> Vec<String> {
    paths
        .iter()
        .map(|p| crate::module_process::identity_key(Path::new(p)))
        .collect()
}

#[test]
fn process_inventory_matches_exact_image_path_not_sibling_or_foreign_install() {
    let inventory = [
        fake_process(9, "httpd.exe", Some(r"D:\XAMPP\apache\bin\httpd.exe")),
        fake_process(8, "httpd.exe", Some(r"D:\xampp-old\apache\bin\httpd.exe")),
        fake_process(7, "httpd.exe", Some(r"D:\xampp\apache\bin\httpd.exe.bak")),
        fake_process(6, "httpd.exe", Some(r"d:\xampp\APACHE\bin\HTTPD.EXE")),
    ];
    let facts = process_facts(
        "apache",
        &allowed(&[r"D:\xampp\apache\bin\httpd.exe"]),
        &inventory,
    );
    assert_eq!(facts.pids, [6, 9]);
    assert!(!facts.unreadable);
}

#[test]
fn protected_relevant_process_is_unknown_but_unrelated_process_is_not() {
    let unrelated = [fake_process(1, "browser.exe", None)];
    assert!(!process_facts("apache", &[], &unrelated).unreadable);
    let protected = [fake_process(1, "HTTPD.EXE", None)];
    let facts = process_facts("apache", &[], &protected);
    assert!(facts.unreadable);
    assert!(facts.pids.is_empty());
}

#[test]
fn mariadb_inventory_accepts_both_configured_server_images_only() {
    let images = [
        r"D:\xampp\mysql\bin\mysqld.exe",
        r"D:\xampp\mysql\bin\mariadbd.exe",
    ];
    let inventory = [
        fake_process(4, "mysqld.exe", Some(images[0])),
        fake_process(3, "mariadbd.exe", Some(images[1])),
        fake_process(2, "mariadbd.exe", Some(r"D:\other\mysql\bin\mariadbd.exe")),
    ];
    let facts = process_facts("mariadb", &allowed(&images), &inventory);
    assert_eq!(facts.pids, [3, 4]);
    assert!(!facts.unreadable);
}

#[test]
fn protected_shared_java_is_relevant_to_tomcat_but_not_apache() {
    let inventory = [fake_process(21, "javaw.exe", None)];
    assert!(process_facts("tomcat", &[], &inventory).unreadable);
    assert!(!process_facts("apache", &[], &inventory).unreadable);
}

#[test]
fn batch_continues_after_failure_in_declared_safe_order() {
    let mut calls = Vec::new();
    let report = run_batch_with(
        &START_ORDER,
        "start",
        || false,
        |id, action| {
            calls.push((id.to_owned(), action.to_owned()));
            if id == "apache" {
                Err(MigrateError::GateBlocked("port occupied".into()))
            } else {
                Ok("done".into())
            }
        },
    );
    assert_eq!(
        calls.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        START_ORDER
    );
    assert_eq!(report.outcomes.len(), 4);
    assert!(!report.outcomes[1].success);
    assert!(report.outcomes[2].success && report.outcomes[3].success);
    assert_eq!(STOP_ORDER, ["mailpit", "tomcat", "apache", "mariadb"]);
}

#[test]
fn batch_cancellation_preserves_completed_outcomes() {
    let mut checks = 0;
    let mut calls = Vec::new();
    let report = run_batch_with(
        &STOP_ORDER,
        "stop",
        || {
            checks += 1;
            checks == 3
        },
        |id, _| {
            calls.push(id.to_owned());
            Ok("stopped".into())
        },
    );
    assert_eq!(calls, ["mailpit", "tomcat"]);
    assert_eq!(report.outcomes.len(), 3);
    assert!(report.outcomes[0].success && report.outcomes[1].success);
    assert_eq!(report.outcomes[2].id, "apache");
    assert!(!report.outcomes[2].success);
}

// These tests exercise the action engine against synthetic machine observations.
struct ActionFixture {
    base: PathBuf,
    root: PathBuf,
    work: PathBuf,
}
impl ActionFixture {
    fn new() -> Self {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".local-work")
            .join(format!("server-decisions-{:016x}", rand::random::<u64>()));
        let root = base.join("xampp");
        let work = base.join("work");
        std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        std::fs::create_dir_all(root.join("apache/bin")).unwrap();
        std::fs::create_dir_all(root.join("apache/conf")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            root.join("mysql/bin/my.ini"),
            "[mysqld]\nport=3307\nbind-address=127.0.0.1\n",
        )
        .unwrap();
        std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 8088\n").unwrap();
        Self { base, root, work }
    }
}
impl Drop for ActionFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

struct DecisionEnv {
    root: PathBuf,
    registered: bool,
    state: u32,
    disabled: bool,
    inventory: Vec<Process>,
    listeners: Vec<(u16, u32)>,
    identity_path: PathBuf,
    identities: std::cell::Cell<u32>,
    reuse_pid: bool,
    changed_image: bool,
    bad_config: bool,
    bad_auth: bool,
    started: std::cell::Cell<bool>,
    post_start_owners: Vec<(u16, u32)>,
    healthy: bool,
    cancel_on_tomcat: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    calls: RefCell<Vec<&'static str>>,
}
impl DecisionEnv {
    fn new(root: &Path, id: &str) -> Self {
        let exe = root.join(if id == "apache" {
            "apache/bin/httpd.exe"
        } else {
            "mysql/bin/mysqld.exe"
        });
        Self {
            root: root.into(),
            registered: id == "apache",
            state: 1,
            disabled: false,
            inventory: vec![],
            listeners: vec![],
            identity_path: exe,
            identities: std::cell::Cell::new(0),
            reuse_pid: false,
            changed_image: false,
            bad_config: false,
            bad_auth: false,
            started: std::cell::Cell::new(false),
            post_start_owners: vec![],
            healthy: true,
            cancel_on_tomcat: None,
            calls: RefCell::new(vec![]),
        }
    }
    fn image(&self) -> String {
        format!("\"{}\"", self.root.join("apache/bin/httpd.exe").display())
    }
}
impl ServerEnv for DecisionEnv {
    fn services(&self) -> Result<Vec<crate::discover::ServiceInfo>> {
        Ok(if self.registered {
            vec![crate::discover::ServiceInfo {
                name: "fake".into(),
                state: String::new(),
                image_path: self.image(),
            }]
        } else {
            vec![]
        })
    }
    fn processes(&self) -> Result<Vec<Process>> {
        Ok(self.inventory.clone())
    }
    fn listeners(&self) -> Result<Vec<(u16, u32)>> {
        Ok(if self.started.get() {
            self.post_start_owners.clone()
        } else {
            self.listeners.clone()
        })
    }
    fn service_state(&self, _: &str) -> Result<(crate::component_service::ServiceState, u32, u32)> {
        let state = if self.started.get() { 4 } else { self.state };
        Ok((
            crate::component_service::ServiceState {
                start_type: if self.disabled {
                    crate::component_service::StartType::Disabled
                } else {
                    crate::component_service::StartType::Manual
                },
                running: state == 4,
                image_path: if self.changed_image {
                    "C:\\other\\httpd.exe".into()
                } else {
                    self.image()
                },
            },
            state,
            if state == 4 { 42 } else { 0 },
        ))
    }
    fn identity(&self, _: u32) -> Result<(PathBuf, u64)> {
        let n = self.identities.get();
        self.identities.set(n + 1);
        Ok((
            self.identity_path.clone(),
            if self.reuse_pid && n > 0 { 200 } else { 100 },
        ))
    }
    fn require_elevated(&self) -> Result<()> {
        Ok(())
    }
    fn apache_config_test(&self, _: &Path, _: &str) -> Result<()> {
        self.calls.borrow_mut().push("config");
        if self.bad_config {
            Err(MigrateError::GateBlocked("bad config".into()))
        } else {
            Ok(())
        }
    }
    fn ports_free(&self, _: &[u16]) -> Result<()> {
        Ok(())
    }
    fn service_start(&self, _: &str) -> Result<()> {
        self.calls.borrow_mut().push("start");
        self.started.set(true);
        Ok(())
    }
    fn service_stop(&self, _: &str) -> Result<()> {
        self.calls.borrow_mut().push("stop");
        Ok(())
    }
    fn health(&self, _: &crate::production_endpoints::Endpoint) -> bool {
        self.healthy
    }
    fn pause(&self) {}
    fn mailpit(&self, _: &Path, _: &Path, _: &str) -> Result<String> {
        self.calls.borrow_mut().push("mailpit");
        Ok("done".into())
    }
    fn tomcat(&self, _: &Path, _: &Path, _: &str) -> Result<String> {
        self.calls.borrow_mut().push("tomcat");
        if let Some(flag) = &self.cancel_on_tomcat {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Ok("done".into())
    }
    fn tomcat_state(
        &self,
        _: &Path,
        _: &Path,
        _: &[(u16, u32)],
    ) -> Result<crate::modules_tomcat::State> {
        Ok(crate::modules_tomcat::State {
            status: "Running".into(),
            pid: Some(42),
            ports: vec![8080],
            can_start: false,
            can_stop: true,
            can_restart: true,
            reason: None,
        })
    }
    fn db_verify(&self, _: &Path, _: Option<&str>) -> Result<()> {
        self.calls.borrow_mut().push("verify");
        if self.bad_auth {
            Err(MigrateError::GateBlocked("authentication failed".into()))
        } else {
            Ok(())
        }
    }
    fn db_shutdown(
        &self,
        _: &Path,
        _: &crate::production_endpoints::Endpoint,
        _: Option<&str>,
    ) -> Result<()> {
        self.calls.borrow_mut().push("shutdown");
        Ok(())
    }
    fn identity_alive(&self, _: u32, _: &Path, _: u64) -> Result<bool> {
        Ok(false)
    }
}

#[test]
fn action_refuses_hidden_and_standalone_apache_before_service_mutation() {
    let f = ActionFixture::new();
    for path in [None, Some(f.root.join("apache/bin/httpd.exe"))] {
        let mut e = DecisionEnv::new(&f.root, "apache");
        e.inventory.push(Process {
            pid: 42,
            parent_pid: 0,
            name: "httpd.exe".into(),
            path,
        });
        assert!(run_one_with(&e, &f.root, &f.work, "apache", "stop", None).is_err());
        assert!(e.calls.borrow().is_empty());
    }
}

#[test]
fn action_refuses_pending_disabled_and_changed_service_image() {
    let f = ActionFixture::new();
    for scenario in 0..3 {
        let mut e = DecisionEnv::new(&f.root, "apache");
        match scenario {
            0 => e.state = 2,
            1 => e.disabled = true,
            _ => e.changed_image = true,
        }
        assert!(run_one_with(&e, &f.root, &f.work, "apache", "start", None).is_err());
        assert!(!e.calls.borrow().contains(&"start"));
    }
}

#[test]
fn bad_apache_restart_config_never_stops_running_service() {
    let f = ActionFixture::new();
    let mut e = DecisionEnv::new(&f.root, "apache");
    e.state = 4;
    e.bad_config = true;
    e.inventory.push(Process {
        pid: 42,
        parent_pid: 0,
        name: "httpd.exe".into(),
        path: Some(e.identity_path.clone()),
    });
    assert!(run_one_with(&e, &f.root, &f.work, "apache", "restart", None).is_err());
    assert!(e.calls.borrow().contains(&"config"));
    assert!(!e.calls.borrow().contains(&"stop"));
}

#[test]
fn mariadb_refuses_foreign_pid_auth_failure_and_pid_reuse_before_shutdown() {
    let f = ActionFixture::new();
    for scenario in 0..3 {
        let mut e = DecisionEnv::new(&f.root, "mariadb");
        e.listeners.push((3307, 42));
        match scenario {
            0 => e.identity_path = f.root.join("foreign.exe"),
            1 => e.bad_auth = true,
            _ => e.reuse_pid = true,
        }
        assert!(run_one_with(&e, &f.root, &f.work, "mariadb", "stop", Some("secret")).is_err());
        assert!(!e.calls.borrow().contains(&"shutdown"));
        if scenario == 0 {
            assert!(!e.calls.borrow().contains(&"verify"));
        }
    }
}

#[test]
fn standalone_mariadb_verified_listener_gets_clean_shutdown() {
    let f = ActionFixture::new();
    let mut e = DecisionEnv::new(&f.root, "mariadb");
    e.listeners.push((3307, 42));
    assert!(run_one_with(&e, &f.root, &f.work, "mariadb", "stop", None).is_ok());
    assert_eq!(*e.calls.borrow(), ["verify", "shutdown"]);
}

#[test]
fn remote_database_endpoint_never_receives_credentials() {
    let f = ActionFixture::new();
    std::fs::write(
        f.root.join("mysql/bin/my.ini"),
        "[mysqld]\nport=3307\nbind-address=192.0.2.1\n",
    )
    .unwrap();
    let mut e = DecisionEnv::new(&f.root, "mariadb");
    e.listeners.push((3307, 42));
    assert!(run_one_with(&e, &f.root, &f.work, "mariadb", "stop", Some("secret")).is_err());
    assert!(e.calls.borrow().is_empty());
}

#[test]
fn open_or_unreadable_component_journal_blocks_actions_and_is_reported() {
    let f = ActionFixture::new();
    let e = DecisionEnv::new(&f.root, "apache");
    std::fs::write(f.work.join("php-update-journal.json"), b"not json").unwrap();
    let report = action_with(&e, &f.root, &f.work, "apache", "start", None).unwrap();
    assert_eq!(report.outcomes.len(), 1);
    assert!(!report.outcomes[0].success);
    assert!(report.outcomes[0]
        .message
        .contains("php-update-journal.json"));
    assert!(e.calls.borrow().is_empty());
}

#[test]
fn install_lock_contention_blocks_action_before_effects() {
    let f = ActionFixture::new();
    let e = DecisionEnv::new(&f.root, "apache");
    let root = f.root.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _held = crate::safety_io::operation_lock(&root).unwrap();
        ready_tx.send(()).unwrap();
        release_rx.recv().unwrap();
    });
    ready_rx.recv().unwrap();
    assert!(run_one_with(&e, &f.root, &f.work, "apache", "start", None).is_err());
    assert!(e.calls.borrow().is_empty());
    release_tx.send(()).unwrap();
    holder.join().unwrap();
}

#[test]
fn capabilities_allow_stopping_off_running_service_and_db_password() {
    let off = capabilities("apache", "Running", true, true, false);
    assert!(!off.start && off.stop && !off.restart && off.admin_stop);
    let db = capabilities("mariadb", "Running", false, false, false);
    assert!(db.stop && db.stop_password && !db.start && !db.admin_stop);
    let unknown = capabilities("apache", "Unknown", true, false, false);
    assert!(!unknown.start && !unknown.stop && !unknown.restart);
    let legacy = capabilities("mercury", "Running", true, false, false);
    assert!(!legacy.start && !legacy.stop && !legacy.restart);
}

#[test]
fn start_requires_owned_ports_and_healthy_server_after_service_mutation() {
    let f = ActionFixture::new();
    for scenario in 0..3 {
        let mut e = DecisionEnv::new(&f.root, "apache");
        e.post_start_owners = match scenario {
            0 => vec![(8088, 42)],
            1 => vec![(8088, 42), (8088, 999)],
            _ => vec![(8088, 42)],
        };
        e.healthy = scenario != 2;
        let report = action_with(&e, &f.root, &f.work, "apache", "start", None).unwrap();
        assert_eq!(
            report.outcomes[0].success,
            scenario == 0,
            "scenario {scenario}: {}",
            report.outcomes[0].message
        );
        assert!(e.calls.borrow().contains(&"start"));
        assert!(!e.calls.borrow().contains(&"stop"));
        if scenario == 1 {
            assert!(e.post_start_owners.contains(&(8088, 999)));
        }
    }
}

#[test]
fn dispatcher_batch_skips_missing_and_unsupported_and_continues_after_failure() {
    let f = ActionFixture::new();
    std::fs::write(f.root.join("apache/bin/httpd.exe"), b"fixture").unwrap();
    std::fs::create_dir_all(f.root.join("tomcat")).unwrap();
    let mut e = DecisionEnv::new(&f.root, "apache");
    e.bad_config = true;
    let report = action_with(&e, &f.root, &f.work, "all", "start", None).unwrap();
    assert_eq!(
        report
            .outcomes
            .iter()
            .map(|o| o.id.as_str())
            .collect::<Vec<_>>(),
        START_ORDER
    );
    assert!(report.outcomes[0].success && report.outcomes[0].message.contains("Skipped"));
    assert!(!report.outcomes[1].success);
    assert!(report.outcomes[2].success && e.calls.borrow().contains(&"tomcat"));
    assert!(report.outcomes[3].success && report.outcomes[3].message.contains("Skipped"));
    assert!(!e.calls.borrow().contains(&"start"));
}

#[test]
fn dispatcher_batch_cancellation_preserves_completed_rows() {
    use std::sync::atomic::Ordering;
    let f = ActionFixture::new();
    std::fs::create_dir_all(f.root.join("tomcat")).unwrap();
    let job = crate::jobs::JobControl::new(None);
    let mut e = DecisionEnv::new(&f.root, "apache");
    e.cancel_on_tomcat = Some(job.cancel_flag());
    let report = crate::jobs::with_job(job, || {
        action_with(&e, &f.root, &f.work, "all", "start", None)
    })
    .unwrap();
    assert!(e.cancel_on_tomcat.as_ref().unwrap().load(Ordering::SeqCst));
    assert_eq!(
        report
            .outcomes
            .iter()
            .map(|o| o.id.as_str())
            .collect::<Vec<_>>(),
        START_ORDER
    );
    assert!(report.outcomes[..3].iter().all(|o| o.success));
    assert!(!report.outcomes[3].success && report.outcomes[3].message.contains("Cancelled"));
    assert!(e.calls.borrow().contains(&"tomcat"));
    assert!(!e.calls.borrow().contains(&"mailpit"));
}

#[test]
fn work_lock_contention_is_reported_without_actions() {
    let f = ActionFixture::new();
    let e = DecisionEnv::new(&f.root, "apache");
    let work = f.work.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _held = crate::safety_io::operation_lock(&work).unwrap();
        ready_tx.send(()).unwrap();
        release_rx.recv().unwrap();
    });
    ready_rx.recv().unwrap();
    let report = action_with(&e, &f.root, &f.work, "apache", "start", None).unwrap();
    assert!(!report.outcomes[0].success);
    assert!(e.calls.borrow().is_empty());
    release_tx.send(()).unwrap();
    holder.join().unwrap();
}

#[test]
fn turned_off_tomcat_rejects_start_but_allows_stop_delegation() {
    let f = ActionFixture::new();
    let path = crate::component_power::journal_path(&f.work, "tomcat");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let journal = crate::component_power::PowerJournal {
        id: "tomcat".into(),
        xampp_root: f.root.clone(),
        services: vec![],
        autostart_previous: None,
        state: crate::component_power::PowerState::Off,
        time: String::new(),
    };
    std::fs::write(path, serde_json::to_vec(&journal).unwrap()).unwrap();
    let e = DecisionEnv::new(&f.root, "apache");
    let start = action_with(&e, &f.root, &f.work, "tomcat", "start", None).unwrap();
    assert!(!start.outcomes[0].success);
    assert!(e.calls.borrow().is_empty());
    let stop = action_with(&e, &f.root, &f.work, "tomcat", "stop", None).unwrap();
    assert!(stop.outcomes[0].success);
    assert_eq!(*e.calls.borrow(), ["tomcat"]);
    let stopped = capabilities("tomcat", "Stopped", true, true, false);
    let running = capabilities("tomcat", "Running", true, true, false);
    assert!(!stopped.start && !stopped.stop);
    assert!(!running.start && running.stop && !running.restart);
}
