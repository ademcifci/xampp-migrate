//! End-to-end action decisions with a fake machine and scratch folders only.
use super::*;
use std::cell::{Cell, RefCell};

struct Fake {
    root: PathBuf,
    state: Cell<u32>,
    port_owner: Cell<Option<u32>>,
    deny_config: bool,
    deny_admin: bool,
    calls: RefCell<Vec<&'static str>>,
}
impl Fake {
    fn exe(&self) -> PathBuf {
        self.root.join("apache/bin/httpd.exe")
    }
}
impl ServerEnv for Fake {
    fn services(&self) -> Result<Vec<crate::discover::ServiceInfo>> {
        Ok(vec![crate::discover::ServiceInfo {
            name: "fake-apache".into(),
            state: String::new(),
            image_path: format!("\"{}\"", self.exe().display()),
        }])
    }
    fn processes(&self) -> Result<Vec<Process>> {
        Ok(if self.state.get() == 4 {
            vec![Process {
                pid: 42,
                parent_pid: 0,
                name: "httpd.exe".into(),
                path: Some(self.exe()),
            }]
        } else {
            vec![]
        })
    }
    fn listeners(&self) -> Result<Vec<(u16, u32)>> {
        Ok(self
            .port_owner
            .get()
            .map(|pid| vec![(80, pid)])
            .unwrap_or_default())
    }
    fn service_state(&self, _: &str) -> Result<(crate::component_service::ServiceState, u32, u32)> {
        Ok((
            crate::component_service::ServiceState {
                start_type: crate::component_service::StartType::Manual,
                running: self.state.get() == 4,
                image_path: format!("\"{}\"", self.exe().display()),
            },
            self.state.get(),
            if self.state.get() == 4 { 42 } else { 0 },
        ))
    }
    fn identity(&self, pid: u32) -> Result<(PathBuf, u64)> {
        if pid == 42 {
            Ok((self.exe(), 123))
        } else {
            Err(MigrateError::GateBlocked("unknown PID".into()))
        }
    }
    fn require_elevated(&self) -> Result<()> {
        if self.deny_admin {
            Err(MigrateError::GateBlocked("administrator required".into()))
        } else {
            Ok(())
        }
    }
    fn apache_config_test(&self, _: &Path, _: &str) -> Result<()> {
        self.calls.borrow_mut().push("config");
        if self.deny_config {
            Err(MigrateError::GateBlocked("bad config".into()))
        } else {
            Ok(())
        }
    }
    fn ports_free(&self, _: &[u16]) -> Result<()> {
        if self.port_owner.get().is_some() {
            Err(MigrateError::GateBlocked("port busy".into()))
        } else {
            Ok(())
        }
    }
    fn service_start(&self, _: &str) -> Result<()> {
        self.calls.borrow_mut().push("start");
        self.state.set(4);
        self.port_owner.set(Some(42));
        Ok(())
    }
    fn service_stop(&self, _: &str) -> Result<()> {
        self.calls.borrow_mut().push("stop");
        self.state.set(1);
        self.port_owner.set(None);
        Ok(())
    }
    fn health(&self, _: &crate::production_endpoints::Endpoint) -> bool {
        true
    }
    fn pause(&self) {}
    fn mailpit(&self, _: &Path, _: &Path, _: &str) -> Result<String> {
        Err(MigrateError::GateBlocked("not used".into()))
    }
    fn tomcat(&self, _: &Path, _: &Path, _: &str) -> Result<String> {
        Err(MigrateError::GateBlocked("not used".into()))
    }
    fn tomcat_state(
        &self,
        _: &Path,
        _: &Path,
        _: &[(u16, u32)],
    ) -> Result<crate::modules_tomcat::State> {
        Err(MigrateError::GateBlocked("not used".into()))
    }
    fn db_verify(&self, _: &Path, _: Option<&str>) -> Result<()> {
        Err(MigrateError::GateBlocked("not used".into()))
    }
    fn db_shutdown(
        &self,
        _: &Path,
        _: &crate::production_endpoints::Endpoint,
        _: Option<&str>,
    ) -> Result<()> {
        panic!("no real database action")
    }
    fn identity_alive(&self, _: u32, _: &Path, _: u64) -> Result<bool> {
        Ok(false)
    }
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn setup() -> (Scratch, PathBuf, PathBuf) {
    let temp = Scratch(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".local-work")
            .join(format!("servers-test-{:016x}", rand::random::<u64>())),
    );
    let root = temp.0.join("xampp");
    let work = temp.0.join("work");
    std::fs::create_dir_all(root.join("apache/bin")).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(root.join("apache/bin/httpd.exe"), b"fixture").unwrap();
    (temp, root, work)
}
fn fake(root: &Path) -> Fake {
    Fake {
        root: root.to_owned(),
        state: Cell::new(1),
        port_owner: Cell::new(None),
        deny_config: false,
        deny_admin: false,
        calls: RefCell::new(vec![]),
    }
}

#[test]
fn failed_config_prevents_service_start() {
    let (_temp, root, work) = setup();
    let mut env = fake(&root);
    env.deny_config = true;
    assert!(run_one_with(&env, &root, &work, "apache", "start", None).is_err());
    assert!(!env.calls.borrow().contains(&"start"));
}
#[test]
fn foreign_listener_prevents_start_without_touching_it() {
    let (_temp, root, work) = setup();
    let env = fake(&root);
    env.port_owner.set(Some(999));
    assert!(run_one_with(&env, &root, &work, "apache", "start", None).is_err());
    assert!(env.calls.borrow().is_empty());
    assert_eq!(env.port_owner.get(), Some(999));
}
#[test]
fn missing_elevation_prevents_service_mutation() {
    let (_temp, root, work) = setup();
    let mut env = fake(&root);
    env.deny_admin = true;
    assert!(run_one_with(&env, &root, &work, "apache", "start", None).is_err());
    assert!(env.calls.borrow().is_empty());
}

#[test]
fn verified_service_start_waits_for_owned_healthy_listener() {
    let (_temp, root, work) = setup();
    let env = fake(&root);
    assert!(run_one_with(&env, &root, &work, "apache", "start", None).is_ok());
    assert_eq!(env.state.get(), 4);
    assert!(env.calls.borrow().contains(&"start"));
}

#[test]
fn mailpit_restart_uses_verified_task_and_checks_elevation_before_stop() {
    use crate::mailpit_update::{env::fake::FakeEnv, layout, task};
    use crate::module_process::ProcessControl;
    let (_temp, root, work) = setup();
    for dir in ["mysql", "php", "htdocs", "mailpit"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(layout::exe(&root), b"fixture").unwrap();
    let ports = layout::Ports::default();
    let json = layout::MailpitJson {
        schema: 1,
        version: "1.34.0".into(),
        sha256: String::new(),
        exe_sha256: String::new(),
        args: layout::install_args(&root, ports),
        smtp_port: ports.smtp,
        http_port: ports.http,
        task_name: Some(task::TASK_NAME.into()),
        mercury_turned_off_by_setup: false,
        mercury_was_running: false,
        files: vec![],
        root_files: vec![],
        installed_at: String::new(),
    };
    layout::save_json(&root, &json).unwrap();
    let env = FakeEnv::new(&root, false, false);
    env.tasks.put(
        task::TASK_NAME,
        &layout::exe(&root).display().to_string(),
        "",
    );
    let initial = env.procs.add(&layout::exe(&root));
    let snapshot = || -> Result<Vec<(u16, u32)>> {
        Ok(env
            .procs
            .find(&layout::exe(&root))?
            .into_iter()
            .flat_map(|p| [(ports.smtp, p.pid), (ports.http, p.pid)])
            .collect())
    };
    env.elevated.set(false);
    assert!(mailpit_action_with(&env, &root, &work, "restart", &snapshot).is_err());
    assert_eq!(env.procs.count(&layout::exe(&root)), 1);
    assert!(env.tasks.calls.borrow().is_empty());
    env.elevated.set(true);
    env.others
        .borrow_mut()
        .insert(ports.smtp, (900, root.join("foreign.exe")));
    assert!(mailpit_action_with(&env, &root, &work, "restart", &snapshot).is_err());
    assert!(!env
        .tasks
        .calls
        .borrow()
        .iter()
        .any(|call| call.starts_with("run ")));
    env.others.borrow_mut().clear();
    env.procs.add(&layout::exe(&root));
    assert!(mailpit_action_with(&env, &root, &work, "restart", &snapshot).is_ok());
    assert!(env
        .tasks
        .calls
        .borrow()
        .iter()
        .any(|call| call.starts_with("run ")));
    let now = env.procs.find(&layout::exe(&root)).unwrap();
    assert_eq!(now.len(), 1);
    assert_ne!(now[0].pid, initial);
}
