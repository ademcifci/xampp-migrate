//! Tests for the Tomcat switch, rollback, recovery and finalize. Every
//! service, registry value, port, HTTP request and Java program is a fake:
//! nothing here touches a real Windows service or the network.
use super::*;
use crate::component_service::fake::FakeServices;
use crate::component_service::fake_procrun::FakeProcrun;
use crate::component_service::{ProcrunParams, ServiceConfig, ServiceManager, ServiceState};
use crate::tomcat_update::env::{HttpAnswer, OwnedTomcat};
use crate::tomcat_update::inventory::TomcatCheck;
use crate::tomcat_update::java::fake::FakeRegistry;
use crate::tomcat_update::java::RegView;
use crate::tomcat_update::prepare::ServerXmlMode;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

const HTTP: u16 = 18080;
const SHUTDOWN: u16 = 18005;
const AJP: u16 = 18009;
const SERVER_XML: &str = r#"<Server port="18005" shutdown="SHUTDOWN"><Service name="Catalina">
<Connector port="18080" protocol="HTTP/1.1" />
<Connector port="18009" protocol="AJP/1.3" secret="s" />
</Service></Server>"#;
const INI: &[u8] = b"[Common]\r\nEdition=\r\n\r\n[BinaryNames]\r\nApache=httpd.exe\r\nTomcat=tomcat8.exe\r\n\r\n[Autostart]\r\nTomcat=0\r\n";
const SCRIPT: &[u8] = b"set \"EXECUTABLE=%CATALINA_HOME%\\bin\\tomcat8.exe\"\r\nif exist \"%CATALINA_HOME%\\bin\\tomcat8.exe\" goto ok\r\n";
const SERVICE_BAT: &str =
    "set                \"JVM9_OPTIONS=--add-opens=java.base/java.lang=ALL-UNNAMED\"\r\n\
set \"JVM9_OPTIONS=%JVM9_OPTIONS%;--add-opens=java.base/java.io=ALL-UNNAMED\"\r\n\
set \"JVM9_OPTIONS=%JVM9_OPTIONS%;--add-opens=java.rmi/sun.rmi.transport=ALL-UNNAMED\"\r\n";

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn tomcat_tree(dir: &Path, version: &str, major: u32, label: &str) {
    write(
        &dir.join("RELEASE-NOTES"),
        format!("Apache Tomcat Version {version}\n"),
    );
    write(&dir.join("lib/catalina.jar"), label);
    write(&dir.join("bin/bootstrap.jar"), label);
    write(&dir.join(format!("bin/tomcat{major}.exe")), label);
    write(&dir.join("bin/service.bat"), SERVICE_BAT);
    write(&dir.join("conf/server.xml"), SERVER_XML);
    write(&dir.join("webapps/ROOT/index.jsp"), "root");
    std::fs::create_dir_all(dir.join("logs")).unwrap();
}

struct Fx {
    base: PathBuf,
    root: PathBuf,
    work: PathBuf,
    java8: PathBuf,
    from: String,
    to: String,
    from_major: u32,
    to_major: u32,
}

impl Fx {
    fn new(from: &str, to: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "xampp-tomcat-switch-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("xampp");
        let work = base.join("work");
        let java8 = base.join("java8");
        for d in ["apache/conf/extra", "htdocs", "mysql", "php"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::create_dir_all(&work).unwrap();
        write(
            &root.join("apache/conf/httpd.conf"),
            "Listen 8088\nInclude \"conf/extra/httpd-ajp.conf\"\n",
        );
        write(
            &root.join("apache/conf/extra/httpd-ajp.conf"),
            "ProxyPass /examples ajp://127.0.0.1:18009/examples smax=0\n",
        );
        write(&java8.join("release"), "JAVA_VERSION=\"1.8.0_511\"\n");
        std::fs::create_dir_all(java8.join("bin/server")).unwrap();
        write(&root.join("xampp-control.ini"), INI);
        write(&root.join("catalina_service.bat"), SCRIPT);
        let major = |v: &str| v.split('.').next().unwrap().parse::<u32>().unwrap();
        let (from_major, to_major) = (major(from), major(to));
        // The old exe name follows XAMPP's own: 8.5 ships tomcat8.exe.
        tomcat_tree(&root.join("tomcat"), from, from_major, "old");
        let prepared = prepare::prepared_dir(&work, to);
        tomcat_tree(&prepared, to, to_major, "new");
        let line = |v: &str| v.split('.').take(2).collect::<Vec<_>>().join(".");
        let marker = PreparedMarker {
            version: to.into(),
            from_version: from.into(),
            xampp_root: root.clone(),
            ready: true,
            line_change: line(from) != line(to),
            javax_conversion: false,
            server_xml_mode: ServerXmlMode::Carried,
            java: None,
            own_apps: Vec::new(),
            prepared_at: Utc::now(),
            report_path: None,
            files: Some(crate::file_inventory::FileInventory::capture(&prepared).unwrap()),
            source: Some(prepare::capture_source(&root.join("tomcat")).unwrap()),
        };
        write(
            &prepare::marker_path(&work, to),
            serde_json::to_vec_pretty(&marker).unwrap(),
        );
        Self {
            base,
            root,
            work,
            java8,
            from: from.into(),
            to: to.into(),
            from_major,
            to_major,
        }
    }

    fn tomcat_version(&self) -> Option<String> {
        installed_version(&self.root)
    }

    fn marker(&self) -> PreparedMarker {
        prepare::load_marker(&self.work, &self.to).unwrap()
    }

    fn opts<'a>(&'a self, auto_rollback: bool) -> SwitchOptions<'a> {
        SwitchOptions {
            xampp_root: Some(&self.root),
            work_root: &self.work,
            version: &self.to,
            auto_rollback,
            accept_javax_conversion: false,
            typed_root: self.root.to_str().unwrap(),
            allow_production_writes: true,
        }
    }

    fn old_exe_image(&self, name: &str) -> String {
        format!(
            "\"{}\" //RS//{name}",
            self.root
                .join("tomcat")
                .join("bin")
                .join(format!("tomcat{}.exe", self.from_major))
                .display()
        )
    }

    fn hashes(&self) -> (String, String) {
        (
            crate::hash::sha256_file(&self.root.join("xampp-control.ini")).unwrap(),
            crate::hash::sha256_file(&self.root.join("catalina_service.bat")).unwrap(),
        )
    }
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

/// A `ServiceManager` that logs, with the tree's version at each call, and
/// keeps the fake machine's ports in step with the service.
struct LoggedServices {
    inner: FakeServices,
    root: PathBuf,
    events: Rc<RefCell<Vec<String>>>,
    ports: Rc<RefCell<BTreeSet<u16>>>,
    on_stop: RefCell<Option<Box<dyn Fn()>>>,
}

impl LoggedServices {
    fn log(&self, what: &str) {
        let v = installed_version(&self.root).unwrap_or_else(|| "none".into());
        self.events
            .borrow_mut()
            .push(format!("{what} (tomcat={v})"));
    }
}

impl ServiceManager for LoggedServices {
    fn query(&self, name: &str) -> Result<ServiceState> {
        self.inner.query(name)
    }
    fn config(&self, name: &str) -> Result<ServiceConfig> {
        self.inner.config(name)
    }
    fn set_image_and_display(&self, name: &str, image: &str, display: &str) -> Result<()> {
        self.log("set_image");
        self.inner.set_image_and_display(name, image, display)
    }
    fn set_start_type(&self, name: &str, start: StartType) -> Result<()> {
        self.inner.set_start_type(name, start)
    }
    fn start(&self, name: &str) -> Result<()> {
        self.log("service start");
        self.inner.start(name)?;
        self.ports.borrow_mut().extend([HTTP, SHUTDOWN, AJP]);
        Ok(())
    }
    fn stop(&self, name: &str) -> Result<()> {
        self.log("service stop");
        self.inner.stop(name)?;
        self.ports.borrow_mut().clear();
        if let Some(hook) = self.on_stop.borrow().as_ref() {
            hook();
        }
        Ok(())
    }
}

#[derive(Default)]
struct OwnedBehavior {
    fail_start: bool,
    exit_early: bool,
    severe_line: Option<String>,
}

struct FakeEnv {
    root: PathBuf,
    svc: LoggedServices,
    procrun: FakeProcrun,
    names: Vec<String>,
    panel: RefCell<Option<String>>,
    ports: Rc<RefCell<BTreeSet<u16>>>,
    events: Rc<RefCell<Vec<String>>>,
    /// (tomcat version in place, url fragment, status)
    http_rules: RefCell<Vec<(String, String, u16)>>,
    java8: PathBuf,
    feature: Option<u32>,
    elevated: Cell<bool>,
    owned: RefCell<OwnedBehavior>,
    on_claim: RefCell<Option<Box<dyn Fn()>>>,
}

impl FakeEnv {
    fn new(fx: &Fx, service: Option<(&str, bool)>) -> Self {
        let events = Rc::new(RefCell::new(Vec::new()));
        let ports = Rc::new(RefCell::new(BTreeSet::new()));
        let inner = FakeServices::default();
        let procrun = FakeProcrun::default();
        let mut names = Vec::new();
        if let Some((name, running)) = service {
            inner.add(name, StartType::Automatic, running, &fx.old_exe_image(name));
            inner.describe(name, &format!("Apache Tomcat {name}"), "LocalSystem");
            procrun.options9.borrow_mut().insert(name.to_owned(), None);
            names.push(name.to_owned());
            if running {
                ports.borrow_mut().extend([HTTP, SHUTDOWN, AJP]);
            }
        }
        Self {
            root: fx.root.clone(),
            svc: LoggedServices {
                inner,
                root: fx.root.clone(),
                events: events.clone(),
                ports: ports.clone(),
                on_stop: RefCell::new(None),
            },
            procrun,
            names,
            panel: RefCell::new(None),
            ports,
            events,
            http_rules: RefCell::new(Vec::new()),
            java8: fx.java8.clone(),
            feature: Some(8),
            elevated: Cell::new(true),
            owned: RefCell::new(OwnedBehavior::default()),
            on_claim: RefCell::new(None),
        }
    }

    fn events(&self) -> Vec<String> {
        self.events.borrow().clone()
    }

    fn service_name(&self) -> &str {
        &self.names[0]
    }
}

struct FakeOwned {
    ports: Rc<RefCell<BTreeSet<u16>>>,
    events: Rc<RefCell<Vec<String>>>,
    exit_early: bool,
}

impl OwnedTomcat for FakeOwned {
    fn exited(&mut self) -> Option<String> {
        self.exit_early.then(|| "exit code 1".to_owned())
    }
    fn shutdown(&mut self, port: Option<u16>, command: &str, _: Duration) -> Result<()> {
        self.events
            .borrow_mut()
            .push(format!("owned shutdown port={port:?} command={command}"));
        self.ports.borrow_mut().clear();
        Ok(())
    }
}

impl Env for FakeEnv {
    fn services(&self) -> &dyn ServiceManager {
        &self.svc
    }
    fn procrun(&self) -> &dyn ProcrunParams {
        &self.procrun
    }
    fn services_from(&self, _: &Path) -> Result<Vec<String>> {
        Ok(self.names.clone())
    }
    fn control_panel_tomcat(&self, _: &Path) -> Result<Option<String>> {
        Ok(self.panel.borrow().clone())
    }
    fn port_answers(&self, port: u16) -> bool {
        self.ports.borrow().contains(&port)
    }
    fn http_get(&self, url: &str) -> HttpAnswer {
        let up = self.ports.borrow().contains(&HTTP);
        let via_apache = url.contains(":8088/");
        if !up && !(via_apache && false) {
            return HttpAnswer {
                error: Some("connection refused".into()),
                ..HttpAnswer::default()
            };
        }
        let version = installed_version(&self.root).unwrap_or_default();
        for (v, fragment, status) in self.http_rules.borrow().iter() {
            if *v == version && url.contains(fragment.as_str()) {
                return HttpAnswer {
                    status: Some(*status),
                    ..HttpAnswer::default()
                };
            }
        }
        HttpAnswer {
            status: Some(200),
            ..HttpAnswer::default()
        }
    }
    fn check(&self, root: &Path, _: &Path) -> TomcatCheck {
        let component = crate::extra_components::detect_with(root, None)
            .into_iter()
            .find(|c| c.id == "tomcat")
            .unwrap();
        let power = crate::component_power::ComponentCheck {
            component,
            services: self
                .names
                .iter()
                .map(|n| crate::component_power::ServiceSummary {
                    name: n.clone(),
                    start_type: Some(StartType::Automatic),
                    running: Some(true),
                })
                .collect(),
            control_panel_processes: Vec::new(),
            autostart: None,
            power_journal_state: None,
            support_warning: None,
            turn_off_blocked: None,
            turn_on_blocked: None,
        };
        let mut reg = FakeRegistry::default();
        let java = self.java8.to_string_lossy().into_owned();
        for view in [RegView::Native64, RegView::Wow32] {
            reg.add(
                view,
                r"SOFTWARE\JavaSoft\Java Runtime Environment\1.8.0_511",
                &[("JavaHome", &java)],
            );
        }
        for n in &self.names {
            reg.add(
                RegView::Native64,
                &format!(r"SOFTWARE\Apache Software Foundation\Procrun 2.0\{n}\Parameters\Java"),
                &[(
                    "Jvm",
                    &self.java8.join("bin/server/jvm.dll").to_string_lossy(),
                )],
            );
        }
        crate::tomcat_update::inventory::check_from(
            root,
            Some(power),
            &reg,
            &|_| None,
            &|home| crate::tomcat_update::java::read_home(home, &|_| None),
            &crate::extra_components::builtin_support(),
            chrono::NaiveDate::from_ymd_opt(2026, 11, 27).unwrap(),
        )
    }
    fn service_java_feature(&self, _: &str) -> Option<u32> {
        self.feature
    }
    fn start_owned(&self, start: &OwnedStart) -> Result<Box<dyn OwnedTomcat>> {
        self.events.borrow_mut().push(format!(
            "owned start home={} java={}",
            start.home.display(),
            start.java.display()
        ));
        let behavior = self.owned.borrow();
        if behavior.fail_start {
            return Err(MigrateError::GateBlocked("couldn't start java".into()));
        }
        if let Some(line) = &behavior.severe_line {
            write(&self.root.join("tomcat/logs/catalina.2026-11-27.log"), line);
        }
        self.ports.borrow_mut().extend([HTTP, SHUTDOWN, AJP]);
        Ok(Box::new(FakeOwned {
            ports: self.ports.clone(),
            events: self.events.clone(),
            exit_early: behavior.exit_early,
        }))
    }
    fn require_elevated(&self, action: &str) -> Result<()> {
        if self.elevated.get() {
            Ok(())
        } else {
            Err(MigrateError::GateBlocked(format!(
                "{action} needs administrator rights"
            )))
        }
    }
    fn claim_install(&self, _: &Path, _: &Path) -> Result<()> {
        if let Some(hook) = self.on_claim.borrow().as_ref() {
            hook();
        }
        Ok(())
    }
    fn pause(&self, _: Duration) {}
}

fn tree_hash(dir: &Path) -> String {
    let inv = crate::file_inventory::FileInventory::capture(dir).unwrap();
    serde_json::to_string(&inv.files).unwrap()
}

fn assert_old_world(fx: &Fx, env: &FakeEnv, ini: &(String, String)) {
    assert_eq!(fx.tomcat_version().as_deref(), Some(fx.from.as_str()));
    assert_eq!(
        std::fs::read_to_string(fx.root.join("tomcat/lib/catalina.jar")).unwrap(),
        "old"
    );
    assert_eq!(
        &fx.hashes(),
        ini,
        "root files are byte for byte as they were"
    );
    if !env.names.is_empty() {
        let config = env.svc.inner.config(env.service_name()).unwrap();
        assert_eq!(config.image_path, fx.old_exe_image(env.service_name()));
        assert_eq!(
            config.display_name,
            format!("Apache Tomcat {}", env.service_name())
        );
        assert_eq!(
            env.procrun.options9.borrow()[env.service_name()],
            None,
            "Options9 absent as before"
        );
    }
    assert!(!fx.root.join(format!("tomcat-incoming-{}", fx.to)).exists());
}

/// Every folder this update could have made still exists or was only moved.
fn kept_dirs(fx: &Fx) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(&fx.root)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("tomcat"))
        .collect();
    names.sort();
    names
}

// ---- happy paths ---------------------------------------------------------------

#[test]
fn patch_update_in_service_mode_stops_swaps_and_starts_without_touching_the_service() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    let before = fx.hashes();
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(
        matches!(report.outcome, SwitchOutcome::Switched),
        "{:?}",
        report.outcome
    );
    assert_eq!(report.mode, RunMode::Service);
    assert_eq!(report.journal.step, SwitchStep::Switched);
    assert_eq!(report.journal.verified, Some(true));
    assert_eq!(
        env.events(),
        vec![
            "service stop (tomcat=9.0.100)".to_owned(),
            "service start (tomcat=9.0.124)".to_owned()
        ],
        "stopped while the old Tomcat was in place, started on the new one"
    );
    assert_eq!(fx.tomcat_version().as_deref(), Some("9.0.124"));
    assert!(fx
        .root
        .join("tomcat-previous-9.0.100/RELEASE-NOTES")
        .is_file());
    assert!(report.service_changes.is_empty() && report.root_file_changes.is_empty());
    assert_eq!(
        fx.hashes(),
        before,
        "a patch update leaves the root files alone"
    );
    assert_eq!(
        env.svc.inner.config("Tomcat9").unwrap().image_path,
        fx.old_exe_image("Tomcat9")
    );
    assert!(
        env.procrun.calls.borrow().is_empty(),
        "the registry wasn't touched"
    );
    assert!(report.regressions.is_empty());
    assert!(watch::passing_count(&report.baseline) >= 2 && !report.after.is_empty());
    assert!(!fx.root.join("tomcat-incoming-9.0.124").exists());
    assert!(
        journal_path(&fx.work).is_file(),
        "stays open until finalize"
    );
}

#[test]
fn line_change_in_service_mode_repoints_the_service_and_edits_the_root_files() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let mut env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    env.feature = Some(17);
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(
        matches!(report.outcome, SwitchOutcome::Switched),
        "{:?}",
        report.outcome
    );
    let config = env.svc.inner.config("Tomcat8").unwrap();
    assert_eq!(
        config.image_path,
        format!(
            "\"{}\" //RS//Tomcat8",
            fx.root
                .join("tomcat")
                .join("bin")
                .join("tomcat9.exe")
                .display()
        ),
        "only the program name changes; the quoting and //RS// stay"
    );
    assert_eq!(config.display_name, "Apache Tomcat 9.0 Tomcat8");
    assert_eq!(
        env.procrun.options9.borrow()["Tomcat8"].as_deref(),
        Some(
            &[
                "--add-opens=java.base/java.lang=ALL-UNNAMED".to_owned(),
                "--add-opens=java.base/java.io=ALL-UNNAMED".to_owned(),
                "--add-opens=java.rmi/sun.rmi.transport=ALL-UNNAMED".to_owned(),
            ][..]
        ),
        "read from the new build's service.bat"
    );
    let ini = std::fs::read_to_string(fx.root.join("xampp-control.ini")).unwrap();
    assert!(ini.contains("Tomcat=tomcat9.exe\r\n") && ini.contains("[Autostart]\r\nTomcat=0\r\n"));
    let script = std::fs::read_to_string(fx.root.join("catalina_service.bat")).unwrap();
    assert!(script.contains("bin\\tomcat9.exe\"") && !script.contains("tomcat8.exe"));
    assert_eq!(report.root_file_changes.len(), 2);
    assert_eq!(report.service_changes.len(), 2);
    assert_eq!(
        env.events(),
        vec![
            "service stop (tomcat=8.5.96)".to_owned(),
            "set_image (tomcat=9.0.124)".to_owned(),
            "service start (tomcat=9.0.124)".to_owned()
        ]
    );
    assert_eq!(report.journal.root_files.len(), 2);
    assert!(report.journal.root_files[0].backup.is_file());
}

#[test]
fn an_existing_options9_is_left_alone_and_java_8_gets_none() {
    // Existing value: untouched, on rollback too.
    let fx = Fx::new("8.5.96", "9.0.124");
    let mut env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    env.feature = Some(17);
    env.procrun
        .options9
        .borrow_mut()
        .insert("Tomcat8".into(), Some(vec!["--mine".into()]));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(matches!(report.outcome, SwitchOutcome::Switched));
    assert_eq!(
        env.procrun.options9.borrow()["Tomcat8"],
        Some(vec!["--mine".to_owned()])
    );
    assert!(!env
        .procrun
        .calls
        .borrow()
        .iter()
        .any(|c| c.starts_with("set_options9")));
    // A service on Java 8: procrun ignores Options9 there, so none is written.
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(matches!(report.outcome, SwitchOutcome::Switched));
    assert_eq!(env.procrun.options9.borrow()["Tomcat8"], None);
    // Unknown Java: written, with a note.
    let fx = Fx::new("8.5.96", "9.0.124");
    let mut env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    env.feature = None;
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(env.procrun.options9.borrow()["Tomcat8"].is_some());
    assert!(report
        .warnings
        .iter()
        .any(|w| w.contains("Java couldn't be told")));
}

#[test]
fn control_panel_mode_starts_the_new_tomcat_once_checks_it_and_stops_it() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, None);
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(
        matches!(report.outcome, SwitchOutcome::Switched),
        "{:?}",
        report.outcome
    );
    assert_eq!(report.mode, RunMode::ControlPanel);
    let v = report
        .verification
        .as_ref()
        .expect("verification start ran");
    assert!(v.started && v.http_port == Some(HTTP) && v.probes[0].passes());
    let events = env.events();
    assert!(events[0].starts_with("owned start home="), "{events:?}");
    assert!(
        events[1].contains("owned shutdown port=Some(18005) command=SHUTDOWN"),
        "{events:?}"
    );
    assert!(
        env.ports.borrow().is_empty(),
        "Tomcat is left stopped, as it was"
    );
    // The root files still change on a line change.
    assert!(std::fs::read_to_string(fx.root.join("xampp-control.ini"))
        .unwrap()
        .contains("Tomcat=tomcat9.exe"));
    assert_eq!(fx.tomcat_version().as_deref(), Some("9.0.124"));
}

#[test]
fn control_panel_mode_skips_the_test_start_when_the_ports_are_taken() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, None);
    // The new server.xml's AJP port is one the old Tomcat didn't use, and
    // another program holds it.
    let prepared = prepare::prepared_dir(&fx.work, "9.0.124");
    write(
        &prepared.join("conf/server.xml"),
        SERVER_XML.replace("18009", "18010"),
    );
    let mut marker = fx.marker();
    marker.files = Some(crate::file_inventory::FileInventory::capture(&prepared).unwrap());
    write(
        &prepare::marker_path(&fx.work, "9.0.124"),
        serde_json::to_vec_pretty(&marker).unwrap(),
    );
    env.ports.borrow_mut().insert(18010);
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(
        matches!(report.outcome, SwitchOutcome::Switched),
        "{:?}",
        report.outcome
    );
    assert!(report.verification.is_none());
    assert!(
        report.warnings.iter().any(|w| w.contains(
            "Tomcat's ports are in use by another program, so the new Tomcat wasn't test-started; start it from the Control Panel and check it"
        )),
        "{:?}",
        report.warnings
    );
    assert!(env.events().is_empty(), "no Tomcat was started");
}

// ---- refusals ----------------------------------------------------------------------

#[test]
fn control_panel_tomcat_that_is_running_refuses_before_any_change() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, None);
    *env.panel.borrow_mut() = Some("it answers on port 18080".into());
    let before = tree_hash(&fx.root.join("tomcat"));
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(
        e.contains("Tomcat is running from the XAMPP Control Panel")
            && e.contains(
                "Stop it there first; XAMPP Toolbox doesn't end programs it didn't start"
            ),
        "{e}"
    );
    assert_eq!(tree_hash(&fx.root.join("tomcat")), before);
    assert!(!journal_path(&fx.work).exists());
    assert!(kept_dirs(&fx) == vec!["tomcat".to_owned()]);
}

#[test]
fn more_than_one_service_an_account_with_a_password_and_missing_authorization_refuse() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let mut env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    env.names.push("Tomcat9b".into());
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(
        e.contains("more than one Tomcat service runs from this folder: Tomcat9, Tomcat9b; XAMPP Toolbox updates one at a time"),
        "{e}"
    );

    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    env.svc
        .inner
        .describe("Tomcat9", "Apache Tomcat Tomcat9", r".\bob");
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(
        e.contains(r"The Tomcat service runs as .\bob. XAMPP Toolbox can't change a service whose account needs a password; update it by hand or switch the service to Local System first."),
        "{e}"
    );
    for ok in [
        "LocalSystem",
        r"NT AUTHORITY\LocalService",
        r"NT AUTHORITY\NetworkService",
        "",
    ] {
        env.svc
            .inner
            .describe("Tomcat9", "Apache Tomcat Tomcat9", ok);
        assert!(
            gather(&env, &fx.root, &fx.work, &fx.opts(true)).is_ok(),
            "{ok}"
        );
    }

    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    env.elevated.set(false);
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(e.contains("administrator rights"), "{e}");

    // Control Panel mode needs administrator rights too: it renames folders
    // in the XAMPP folder and edits two files there.
    let env = FakeEnv::new(&fx, None);
    env.elevated.set(false);
    let before = tree_hash(&fx.root.join("tomcat"));
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(e.contains("administrator rights"), "{e}");
    assert_eq!(tree_hash(&fx.root.join("tomcat")), before);
    assert!(!journal_path(&fx.work).exists() && env.events().is_empty());
    assert_eq!(kept_dirs(&fx), vec!["tomcat".to_owned()]);

    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    let mut opts = fx.opts(true);
    opts.allow_production_writes = false;
    assert!(switch_with(&env, &opts)
        .unwrap_err()
        .to_string()
        .contains("production-write authorization"));
    let mut opts = fx.opts(true);
    opts.typed_root = "D:\\somewhere\\else";
    assert!(switch_with(&env, &opts)
        .unwrap_err()
        .to_string()
        .contains("typed folder doesn't match"));
    assert!(env.events().is_empty() && !journal_path(&fx.work).exists());
    assert_eq!(fx.tomcat_version().as_deref(), Some("9.0.100"));
}

#[test]
fn drift_unprepared_turned_off_and_javax_all_refuse_before_any_change() {
    // Production changed since prepare.
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    write(&fx.root.join("tomcat/conf/tomcat-users.xml"), "<changed/>");
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(
        e.contains("Tomcat changed since it was prepared; prepare it again"),
        "{e}"
    );
    // The prepared files changed.
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    write(
        &prepare::prepared_dir(&fx.work, "9.0.124").join("lib/catalina.jar"),
        "tampered",
    );
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(e.contains("Tomcat changed since it was prepared"), "{e}");
    // Never prepared.
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    let mut opts = fx.opts(true);
    opts.version = "9.0.125";
    assert!(switch_with(&env, &opts)
        .unwrap_err()
        .to_string()
        .contains("hasn't been prepared"));
    // Turned off, or a power change half done.
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    let power = |state| crate::component_power::PowerJournal {
        id: "tomcat".into(),
        xampp_root: fx.root.clone(),
        services: Vec::new(),
        autostart_previous: None,
        state,
        time: String::new(),
    };
    let path = crate::component_power::journal_path(&fx.work, "tomcat");
    write(
        &path,
        serde_json::to_vec(&power(crate::component_power::PowerState::Off)).unwrap(),
    );
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(
        e.contains("Tomcat is turned off; turn it back on first"),
        "{e}"
    );
    write(
        &path,
        serde_json::to_vec(&power(crate::component_power::PowerState::TurningOn)).unwrap(),
    );
    assert!(switch_with(&env, &fx.opts(true))
        .unwrap_err()
        .to_string()
        .contains("was interrupted"));
    assert!(env.events().is_empty());
    // Another component's open journal.
    std::fs::remove_file(&path).unwrap();
    write(
        &fx.work.join("php-update-journal.json"),
        r#"{"step":"switched"}"#,
    );
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(e.contains("still open"), "{e}");
    assert_eq!(fx.tomcat_version().as_deref(), Some("9.0.100"));
    assert!(!journal_path(&fx.work).exists());
}

#[test]
fn a_javax_conversion_needs_the_acknowledgement() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    let mut marker = fx.marker();
    marker.javax_conversion = true;
    write(
        &prepare::marker_path(&fx.work, "9.0.124"),
        serde_json::to_vec_pretty(&marker).unwrap(),
    );
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(
        e.contains("--accept-javax-conversion") && e.contains("jakarta"),
        "{e}"
    );
    assert_eq!(fx.tomcat_version().as_deref(), Some("9.0.100"));
    let mut opts = fx.opts(true);
    opts.accept_javax_conversion = true;
    let report = switch_with(&env, &opts).unwrap();
    assert!(matches!(report.outcome, SwitchOutcome::Switched));
}

// ---- regressions ---------------------------------------------------------------------

#[test]
fn a_page_that_stops_answering_rolls_back_automatically() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let originals = fx.hashes();
    // The new Tomcat serves Apache's proxied path with a 503.
    env.http_rules
        .borrow_mut()
        .push(("9.0.124".into(), "/examples/".into(), 503));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    match &report.outcome {
        SwitchOutcome::RolledBack { reason } => {
            assert!(
                reason.contains("pages that loaded before the switch fail now"),
                "{reason}"
            );
            assert!(
                reason.contains("/examples/ answered 200 before and 503 now"),
                "{reason}"
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(!report.regressions.is_empty());
    assert_old_world(&fx, &env, &originals);
    assert_eq!(report.journal.step, SwitchStep::RolledBack);
    let failed = report.journal.failed_dir.clone().unwrap();
    assert!(
        failed.join("RELEASE-NOTES").is_file(),
        "the new Tomcat is kept, not deleted"
    );
    assert!(
        env.svc.inner.state("Tomcat8").running,
        "the service runs again on the old Tomcat"
    );
    assert!(env
        .events()
        .last()
        .unwrap()
        .contains("service start (tomcat=8.5.96)"));
}

#[test]
fn without_auto_rollback_the_journal_stays_open_and_names_the_rollback_command() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    env.http_rules
        .borrow_mut()
        .push(("9.0.124".into(), ":18080/".into(), 500));
    let report = switch_with(&env, &fx.opts(false)).unwrap();
    match &report.outcome {
        SwitchOutcome::NeedsRollback { reason } => {
            assert!(
                reason.contains("tomcat rollback --approve --confirm-root"),
                "{reason}"
            )
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(report.journal.verified, Some(false));
    assert!(report
        .journal
        .message
        .as_deref()
        .unwrap()
        .contains("tomcat rollback"));
    let saved = load_journal(&fx.work).unwrap().unwrap();
    assert!(
        saved.is_open() && saved.step == SwitchStep::TomcatStarted && saved.verified == Some(false)
    );
    assert_eq!(fx.tomcat_version().as_deref(), Some("9.0.124"));
    // Finalize refuses; rollback goes back.
    assert!(finalize(Some(&fx.root), &fx.work, None, false, true)
        .unwrap_err()
        .to_string()
        .contains("didn't finish"));
    let (journal, _) = rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(journal.step, SwitchStep::RolledBack);
    assert_eq!(fx.tomcat_version().as_deref(), Some("9.0.100"));
}

#[test]
fn a_page_that_failed_before_the_switch_is_not_a_regression() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    env.http_rules
        .borrow_mut()
        .push(("9.0.100".into(), "/examples/".into(), 404));
    env.http_rules
        .borrow_mut()
        .push(("9.0.124".into(), "/examples/".into(), 404));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(matches!(report.outcome, SwitchOutcome::Switched));
}

#[test]
fn control_panel_mode_rolls_back_when_the_new_tomcat_logs_severe_or_doesnt_start() {
    for (tag, behavior) in [
        (
            "severe",
            OwnedBehavior {
                severe_line: Some(
                    "27-Nov-2026 10:00:00.000 SEVERE [main] candidate-log-marker password=hidden"
                        .into(),
                ),
                ..OwnedBehavior::default()
            },
        ),
        (
            "exited",
            OwnedBehavior {
                exit_early: true,
                ..OwnedBehavior::default()
            },
        ),
        (
            "no java",
            OwnedBehavior {
                fail_start: true,
                ..OwnedBehavior::default()
            },
        ),
    ] {
        let fx = Fx::new("8.5.96", "9.0.124");
        let env = FakeEnv::new(&fx, None);
        let originals = fx.hashes();
        *env.owned.borrow_mut() = behavior;
        let report = switch_with(&env, &fx.opts(true)).unwrap();
        assert!(
            matches!(report.outcome, SwitchOutcome::RolledBack { .. }),
            "{tag}: {:?}",
            report.outcome
        );
        if tag == "severe" {
            let SwitchOutcome::RolledBack { reason } = &report.outcome else {
                unreachable!()
            };
            assert!(reason.contains("candidate-log-marker"), "{reason}");
            assert!(reason.contains("Recent"), "{reason}");
            assert!(!reason.contains("hidden"), "{reason}");
        }
        assert_old_world(&fx, &env, &originals);
        assert!(
            env.ports.borrow().is_empty(),
            "{tag}: the test copy is stopped"
        );
    }
}

// ---- failures at each step ---------------------------------------------------------------

fn lock_exclusively(path: &Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

#[test]
fn a_failed_copy_changes_nothing_and_closes_the_journal() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let originals = fx.hashes();
    let prepared = prepare::prepared_dir(&fx.work, "9.0.124");
    *env.on_claim.borrow_mut() = Some(Box::new(move || {
        std::fs::remove_file(prepared.join("bin/bootstrap.jar")).unwrap()
    }));
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(!e.is_empty());
    assert_old_world(&fx, &env, &originals);
    assert!(env.events().is_empty(), "the service was never stopped");
    assert_eq!(
        load_journal(&fx.work).unwrap().unwrap().step,
        SwitchStep::RolledBack
    );
    assert_eq!(kept_dirs(&fx), vec!["tomcat".to_owned()]);
    // The same install can switch again once prepared again.
    assert!(load_journal(&fx.work)
        .unwrap()
        .is_some_and(|j| !j.is_open()));
}

#[test]
fn a_failed_stop_leaves_the_old_tomcat_running_and_everything_as_it_was() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let originals = fx.hashes();
    env.svc.inner.fail_stop.set(true);
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(
        matches!(report.outcome, SwitchOutcome::RolledBack { .. }),
        "{:?}",
        report.outcome
    );
    assert_old_world(&fx, &env, &originals);
    assert!(env.svc.inner.state("Tomcat8").running);
    assert_eq!(report.journal.step, SwitchStep::RolledBack);
    // The unused incoming copy was moved aside, not deleted.
    assert!(report
        .journal
        .failed_dir
        .as_ref()
        .unwrap()
        .join("RELEASE-NOTES")
        .is_file());
}

#[test]
fn a_failed_first_rename_restores_the_service_and_loses_nothing() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let originals = fx.hashes();
    let held = Rc::new(RefCell::new(Vec::new()));
    let (h, path) = (held.clone(), fx.root.join("tomcat/lib/catalina.jar"));
    *env.svc.on_stop.borrow_mut() = Some(Box::new(move || {
        h.borrow_mut().push(lock_exclusively(&path))
    }));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    // The lock is still held during the automatic rollback, which has nothing to move.
    assert!(
        matches!(report.outcome, SwitchOutcome::RolledBack { .. }),
        "{:?}",
        report.outcome
    );
    held.borrow_mut().clear();
    assert_old_world(&fx, &env, &originals);
    assert!(env.svc.inner.state("Tomcat8").running);
    assert!(fx.root.join("tomcat/RELEASE-NOTES").is_file());
}

#[test]
fn a_failed_second_rename_is_recoverable_by_rollback() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let originals = fx.hashes();
    let held = Rc::new(RefCell::new(Vec::new()));
    let (h, path) = (
        held.clone(),
        fx.root.join("tomcat-incoming-9.0.124/lib/catalina.jar"),
    );
    *env.svc.on_stop.borrow_mut() = Some(Box::new(move || {
        h.borrow_mut().push(lock_exclusively(&path))
    }));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    // The incoming copy is held, so even the rollback can't move it aside yet.
    let reason = match &report.outcome {
        SwitchOutcome::NeedsRollback { reason } => reason.clone(),
        other => panic!("{other:?}"),
    };
    assert!(reason.contains("still in use"), "{reason}");
    // The old Tomcat is already back in place (the rollback's first move).
    assert_eq!(fx.tomcat_version().as_deref(), Some("8.5.96"));
    held.borrow_mut().clear();
    let (journal, _) = rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(journal.step, SwitchStep::RolledBack);
    assert_old_world(&fx, &env, &originals);
    assert!(env.svc.inner.state("Tomcat8").running);
    assert!(journal
        .failed_dir
        .as_ref()
        .unwrap()
        .join("RELEASE-NOTES")
        .is_file());
}

#[test]
fn a_failed_root_file_edit_is_recoverable_by_rollback() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let originals = fx.hashes();
    let held = Rc::new(RefCell::new(Vec::new()));
    let (h, ini) = (held.clone(), fx.root.join("xampp-control.ini"));
    *env.svc.on_stop.borrow_mut() = Some(Box::new(move || {
        h.borrow_mut().push(lock_exclusively(&ini))
    }));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    // The held file blocks the edit, and the automatic rollback can't read it either.
    assert!(
        matches!(report.outcome, SwitchOutcome::NeedsRollback { .. }),
        "{:?}",
        report.outcome
    );
    // Nothing was lost: the check ran before anything moved back.
    assert!(load_journal(&fx.work).unwrap().unwrap().is_open());
    held.borrow_mut().clear();
    let (journal, _) = rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(journal.step, SwitchStep::RolledBack);
    assert_old_world(&fx, &env, &originals);
    assert!(env.svc.inner.state("Tomcat8").running);
}

#[test]
fn a_failed_service_change_puts_the_root_files_and_folders_back() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let originals = fx.hashes();
    env.svc.inner.fail_set_image.set(true);
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(
        matches!(report.outcome, SwitchOutcome::RolledBack { .. }),
        "{:?}",
        report.outcome
    );
    assert_old_world(&fx, &env, &originals);
    assert!(env.svc.inner.state("Tomcat8").running);
    assert_eq!(fx.tomcat_version().as_deref(), Some("8.5.96"));
}

#[test]
fn a_failed_options9_write_restores_the_image_path() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let mut env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    env.feature = Some(17);
    let originals = fx.hashes();
    env.procrun.fail_set.set(true);
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(
        matches!(report.outcome, SwitchOutcome::RolledBack { .. }),
        "{:?}",
        report.outcome
    );
    env.procrun.fail_set.set(false);
    assert_old_world(&fx, &env, &originals);
}

#[test]
fn a_service_that_wont_start_leaves_a_journal_that_rollback_can_finish() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let originals = fx.hashes();
    env.svc.inner.fail_start.set(true);
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    // The start fails again during the automatic rollback, so the folders and
    // settings are back but the journal stays open for a second try.
    let reason = match &report.outcome {
        SwitchOutcome::NeedsRollback { reason } => reason.clone(),
        other => panic!("{other:?}"),
    };
    assert!(reason.contains("didn't start"), "{reason}");
    assert_eq!(fx.tomcat_version().as_deref(), Some("8.5.96"));
    assert!(load_journal(&fx.work).unwrap().unwrap().is_open());
    env.svc.inner.fail_start.set(false);
    let (journal, report) = rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(journal.step, SwitchStep::RolledBack);
    assert!(report.service_started);
    assert_old_world(&fx, &env, &originals);
    assert!(env.svc.inner.state("Tomcat8").running);
}

// ---- crash recovery -------------------------------------------------------------------------

/// Runs a switch that fails at `hook` with auto-rollback off, leaving the
/// journal and disk exactly as a crash at that point would.
fn left_at(fx: &Fx, env: &FakeEnv, fail: impl FnOnce(&FakeEnv)) -> SwitchStep {
    fail(env);
    let report = switch_with(env, &fx.opts(false)).unwrap();
    assert!(
        !matches!(report.outcome, SwitchOutcome::Switched),
        "the failure should have stopped the switch: {:?}",
        report.outcome
    );
    load_journal(&fx.work).unwrap().unwrap().step
}

#[test]
fn recover_returns_to_the_old_tomcat_from_every_step_a_crash_can_leave() {
    type Fail = Box<dyn Fn(&FakeEnv)>;
    // (what fails, the step the journal is left at). Failures before the
    // renames always roll back in the same run, so the earlier steps are
    // covered by the hand-built journals below.
    let cases: Vec<(&str, SwitchStep, Fail)> = vec![
        (
            "service change",
            SwitchStep::RootFilesChanged,
            Box::new(|e| e.svc.inner.fail_set_image.set(true)),
        ),
        (
            "start",
            SwitchStep::ServiceChanged,
            Box::new(|e| e.svc.inner.fail_start.set(true)),
        ),
    ];
    for (name, step, fail) in cases {
        let fx = Fx::new("8.5.96", "9.0.124");
        let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
        let originals = fx.hashes();
        let reached = left_at(&fx, &env, |e| fail(e));
        assert_eq!(reached, step, "{name}");
        // Whatever failed is fixed (or the machine was restarted), then recover.
        env.svc.inner.fail_stop.set(false);
        env.svc.inner.fail_set_image.set(false);
        env.svc.inner.fail_start.set(false);
        let report = recover_on(
            &env,
            Some(&fx.root),
            &fx.work,
            fx.root.to_str().unwrap(),
            true,
        )
        .unwrap();
        assert_eq!(report.action, "rolled_back", "{name}");
        assert_old_world(&fx, &env, &originals);
        assert!(env.svc.inner.state("Tomcat8").running, "{name}");
        assert_eq!(
            load_journal(&fx.work).unwrap().unwrap().step,
            SwitchStep::RolledBack
        );
        // Nothing was deleted: the new Tomcat is in a failed folder.
        let kept = kept_dirs(&fx);
        assert!(
            kept.iter().any(|n| n.starts_with("tomcat-failed-9.0.124")),
            "{name}: {kept:?}"
        );
    }
}

fn hand_journal(fx: &Fx, step: SwitchStep, was_running: bool) -> SwitchJournal {
    SwitchJournal {
        xampp_root: fx.root.clone(),
        mode: RunMode::Service,
        from_version: fx.from.clone(),
        to_version: fx.to.clone(),
        from_major: fx.from_major,
        to_major: fx.to_major,
        line_change: false,
        javax_conversion: false,
        was_running,
        service: Some(ServiceSnapshot {
            name: "Tomcat9".into(),
            image_path: fx.old_exe_image("Tomcat9"),
            display_name: "Apache Tomcat Tomcat9".into(),
            description: None,
            account: "LocalSystem".into(),
            options9: None,
        }),
        service_plan: None,
        previous_dir: fx.root.join(format!("tomcat-previous-{}", fx.from)),
        incoming_dir: fx.root.join(format!("tomcat-incoming-{}", fx.to)),
        failed_dir: None,
        root_files: Vec::new(),
        auto_rollback: true,
        step,
        verified: None,
        message: None,
        started_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

#[test]
fn recover_from_a_crash_right_after_the_journal_or_the_copy_moves_the_unused_copy_aside() {
    for step in [SwitchStep::Started, SwitchStep::Copied] {
        let fx = Fx::new("9.0.100", "9.0.124");
        let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
        let originals = fx.hashes();
        let journal = hand_journal(&fx, step, true);
        if step == SwitchStep::Copied {
            crate::php_update::prepare::copy_tree(
                &prepare::prepared_dir(&fx.work, "9.0.124"),
                &journal.incoming_dir,
            )
            .unwrap();
        }
        journal.clone().save(&fx.work).unwrap();
        let report = recover_on(
            &env,
            Some(&fx.root),
            &fx.work,
            fx.root.to_str().unwrap(),
            true,
        )
        .unwrap();
        assert_eq!(report.action, "rolled_back");
        assert_old_world(&fx, &env, &originals);
        // Tomcat kept running the whole time: nothing needed stopping.
        assert!(env.events().is_empty(), "{step:?}: {:?}", env.events());
        assert!(env.svc.inner.state("Tomcat9").running);
        let kept = kept_dirs(&fx);
        assert_eq!(
            kept.iter().any(|n| n.starts_with("tomcat-failed-")),
            step == SwitchStep::Copied,
            "{kept:?}"
        );
    }
}

#[test]
fn recover_handles_a_journal_written_before_a_rename_or_after_it_without_a_save() {
    for crash in ["after first rename", "after second rename"] {
        let fx = Fx::new("9.0.100", "9.0.124");
        let env = FakeEnv::new(&fx, Some(("Tomcat9", false)));
        let originals = fx.hashes();
        // A journal as written at `Stopped`, then the disk moves on without a save.
        let mut journal = SwitchJournal {
            xampp_root: fx.root.clone(),
            mode: RunMode::Service,
            from_version: "9.0.100".into(),
            to_version: "9.0.124".into(),
            from_major: 9,
            to_major: 9,
            line_change: false,
            javax_conversion: false,
            was_running: false,
            service: Some(ServiceSnapshot {
                name: "Tomcat9".into(),
                image_path: fx.old_exe_image("Tomcat9"),
                display_name: "Apache Tomcat Tomcat9".into(),
                description: None,
                account: "LocalSystem".into(),
                options9: None,
            }),
            service_plan: None,
            previous_dir: fx.root.join("tomcat-previous-9.0.100"),
            incoming_dir: fx.root.join("tomcat-incoming-9.0.124"),
            failed_dir: None,
            root_files: Vec::new(),
            auto_rollback: true,
            step: SwitchStep::Stopped,
            verified: None,
            message: None,
            started_at: Utc::now(),
            updated_at: Utc::now(),
        };
        std::fs::rename(
            prepare::prepared_dir(&fx.work, "9.0.124"),
            &journal.incoming_dir,
        )
        .unwrap();
        std::fs::rename(fx.root.join("tomcat"), &journal.previous_dir).unwrap();
        if crash == "after second rename" {
            std::fs::rename(&journal.incoming_dir, fx.root.join("tomcat")).unwrap();
        }
        journal.save(&fx.work).unwrap();
        let report = recover_on(
            &env,
            Some(&fx.root),
            &fx.work,
            fx.root.to_str().unwrap(),
            true,
        )
        .unwrap();
        assert_eq!(report.action, "rolled_back", "{crash}");
        assert_old_world(&fx, &env, &originals);
        assert!(
            !env.svc.inner.state("Tomcat9").running,
            "it wasn't running before either"
        );
        assert!(
            kept_dirs(&fx)
                .iter()
                .any(|n| n.starts_with("tomcat-failed-9.0.124")),
            "{crash}"
        );
    }
}

#[test]
fn recover_after_switched_keeps_the_update_and_starts_the_service_if_needed() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(matches!(report.outcome, SwitchOutcome::Switched));
    // The machine went down after Switched: the service isn't running.
    env.svc.inner.stop("Tomcat8").unwrap();
    let r = recover_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(r.action, "kept");
    assert!(env.svc.inner.state("Tomcat8").running);
    assert_eq!(fx.tomcat_version().as_deref(), Some("9.0.124"));
    // If the service still points at the old program, recover refuses precisely.
    env.svc
        .inner
        .set_image_and_display("Tomcat8", &fx.old_exe_image("Tomcat8"), "x")
        .unwrap();
    let e = recover_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("points at") && e.contains("tomcat8.exe"), "{e}");
}

#[test]
fn a_disk_state_that_matches_no_step_is_refused_precisely_and_nothing_moves() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    env.svc.inner.fail_start.set(true);
    let _ = left_at(&fx, &env, |_| {});
    env.svc.inner.fail_start.set(false);
    // tomcat holds the new one, and the previous folder is gone.
    let journal = load_journal(&fx.work).unwrap().unwrap();
    let hidden = fx.base.join("hidden-previous");
    std::fs::rename(&journal.previous_dir, &hidden).unwrap();
    let before = kept_dirs(&fx);
    let e = rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true,
    )
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("can't tell which Tomcat is in place")
            && e.contains("nothing was stopped or rolled back"),
        "{e}"
    );
    assert_eq!(kept_dirs(&fx), before);
    assert!(
        env.svc.inner.state("Tomcat9").running
            || !env
                .events()
                .iter()
                .any(|x| x.contains("stop (tomcat=9.0.124)"))
    );
    // A previous folder holding the wrong Tomcat is refused too.
    std::fs::rename(&hidden, &journal.previous_dir).unwrap();
    std::fs::write(
        journal.previous_dir.join("RELEASE-NOTES"),
        "Apache Tomcat Version 7.0.1\n",
    )
    .unwrap();
    let e = rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true,
    )
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("should hold Tomcat 9.0.100 but holds 7.0.1"),
        "{e}"
    );
}

#[test]
fn rollback_refuses_a_root_file_someone_edited_after_the_update() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(matches!(report.outcome, SwitchOutcome::Switched));
    write(&fx.root.join("xampp-control.ini"), b"edited by hand\r\n");
    let events_before = env.events().len();
    let e = rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("was changed after the update edited it"), "{e}");
    assert_eq!(
        env.events().len(),
        events_before,
        "the service wasn't stopped"
    );
    assert_eq!(fx.tomcat_version().as_deref(), Some("9.0.124"));
}

#[test]
fn a_manual_rollback_after_a_finished_switch_restores_everything_byte_for_byte() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat8", true)));
    let originals = fx.hashes();
    let old_tree = tree_hash(&fx.root.join("tomcat"));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(matches!(report.outcome, SwitchOutcome::Switched));
    let (journal, rolled) = rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(journal.step, SwitchStep::RolledBack);
    assert!(rolled.service_started);
    assert_old_world(&fx, &env, &originals);
    assert_eq!(
        tree_hash(&fx.root.join("tomcat")),
        old_tree,
        "the old Tomcat is byte for byte what it was"
    );
    assert!(rolled.failed_dir.unwrap().join("RELEASE-NOTES").is_file());
    // A second rollback has nothing to do.
    assert!(rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true
    )
    .is_err());
    // And a new switch is possible again after finalize closes the record.
    finalize(Some(&fx.root), &fx.work, None, false, false).unwrap();
}

#[test]
fn rollback_needs_the_same_authorization_as_the_switch() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    switch_with(&env, &fx.opts(true)).unwrap();
    assert!(rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        false
    )
    .unwrap_err()
    .to_string()
    .contains("production-write authorization"));
    assert!(
        rollback_on(&env, Some(&fx.root), &fx.work, "D:\\other", true)
            .unwrap_err()
            .to_string()
            .contains("typed folder doesn't match")
    );
    env.elevated.set(false);
    assert!(rollback_on(
        &env,
        Some(&fx.root),
        &fx.work,
        fx.root.to_str().unwrap(),
        true
    )
    .unwrap_err()
    .to_string()
    .contains("administrator rights"));
    assert_eq!(fx.tomcat_version().as_deref(), Some("9.0.124"));
}

// ---- finalize ---------------------------------------------------------------------------------

#[test]
fn finalize_keeps_the_previous_folder_unless_deleting_is_authorized() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    switch_with(&env, &fx.opts(true)).unwrap();
    let previous = fx.root.join("tomcat-previous-9.0.100");
    // Deleting needs the typed folder and the authorization.
    assert!(finalize(Some(&fx.root), &fx.work, None, true, true)
        .unwrap_err()
        .to_string()
        .contains("type the XAMPP folder again"));
    assert!(finalize(Some(&fx.root), &fx.work, Some("D:\\other"), true, true).is_err());
    assert!(
        finalize(Some(&fx.root), &fx.work, fx.root.to_str(), true, false)
            .unwrap_err()
            .to_string()
            .contains("production-write authorization")
    );
    assert!(previous.is_dir() && journal_path(&fx.work).is_file());
    // Keep.
    let kept = finalize(Some(&fx.root), &fx.work, None, false, false).unwrap();
    assert_eq!(kept.kept, vec![previous.clone()]);
    assert!(kept.deleted.is_empty() && previous.is_dir());
    assert!(!journal_path(&fx.work).exists() && kept.journal_archived_to.is_file());
}

#[test]
fn finalize_deletes_only_the_previous_folder_and_never_a_failed_one() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    switch_with(&env, &fx.opts(true)).unwrap();
    let report = finalize(Some(&fx.root), &fx.work, fx.root.to_str(), true, true).unwrap();
    assert_eq!(
        report.deleted,
        vec![fx.root.join("tomcat-previous-9.0.100")]
    );
    assert!(!fx.root.join("tomcat-previous-9.0.100").exists());
    assert!(fx.root.join("tomcat/RELEASE-NOTES").is_file());
    assert!(!journal_path(&fx.work).exists());

    // After a rollback, the failed folder is kept even with delete_old.
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    env.http_rules
        .borrow_mut()
        .push(("9.0.124".into(), ":18080/".into(), 500));
    let report = switch_with(&env, &fx.opts(true)).unwrap();
    assert!(matches!(report.outcome, SwitchOutcome::RolledBack { .. }));
    let failed = report.journal.failed_dir.clone().unwrap();
    let done = finalize(Some(&fx.root), &fx.work, fx.root.to_str(), true, true).unwrap();
    assert!(done.deleted.is_empty() && done.kept == vec![failed.clone()]);
    assert!(failed.is_dir());
}

#[test]
fn an_open_journal_blocks_a_second_switch_and_status_reports_it() {
    let fx = Fx::new("9.0.100", "9.0.124");
    let env = FakeEnv::new(&fx, Some(("Tomcat9", true)));
    let before = update_status(Some(&fx.root), &fx.work);
    assert_eq!(before.current_version.as_deref(), Some("9.0.100"));
    assert_eq!(before.ready_to_switch, vec!["9.0.124".to_owned()]);
    assert_eq!(
        before.previous_dir,
        Some(fx.root.join("tomcat-previous-9.0.100"))
    );
    switch_with(&env, &fx.opts(true)).unwrap();
    let e = switch_with(&env, &fx.opts(true)).unwrap_err().to_string();
    assert!(e.contains("waiting to be finalized"), "{e}");
    let status = update_status(Some(&fx.root), &fx.work);
    assert_eq!(status.journal.as_ref().unwrap().step, SwitchStep::Switched);
    assert!(
        status.ready_to_switch.is_empty(),
        "no longer prepared from this Tomcat"
    );
    // Recovery records list it, and a closed one disappears.
    let records = crate::component_swap::open_records(&fx.work);
    assert!(
        records
            .iter()
            .any(|r| r.what == "Tomcat update" && r.detail == "switched"),
        "{records:?}"
    );
    finalize(Some(&fx.root), &fx.work, None, false, false).unwrap();
    assert!(crate::component_swap::open_records(&fx.work).is_empty());
    // An unreadable journal is reported, not read as "no update".
    write(&journal_path(&fx.work), "garbage");
    let status = update_status(Some(&fx.root), &fx.work);
    assert!(status.journal_unreadable && status.journal.is_none());
}

#[test]
fn the_new_builds_java_9_options_are_read_from_its_service_bat() {
    let fx = Fx::new("8.5.96", "9.0.124");
    let dir = prepare::prepared_dir(&fx.work, "9.0.124");
    assert_eq!(read_jvm9_options(&dir).unwrap().len(), 3);
    write(&dir.join("bin/service.bat"), "echo nothing here\r\n");
    assert!(read_jvm9_options(&dir)
        .unwrap_err()
        .to_string()
        .contains("couldn't be read from the new Tomcat's bin\\service.bat"));
}

#[test]
fn the_service_command_line_keeps_its_quoting_and_only_the_program_changes() {
    assert_eq!(
        repointed_image_path(r#""D:\xampp\tomcat\bin\tomcat8.exe" //RS//Tomcat8"#, 9).unwrap(),
        r#""D:\xampp\tomcat\bin\tomcat9.exe" //RS//Tomcat8"#
    );
    assert_eq!(
        repointed_image_path(r#"D:\xampp\tomcat\bin\Tomcat9.exe //RS//Tomcat"#, 10).unwrap(),
        r#"D:\xampp\tomcat\bin\tomcat10.exe //RS//Tomcat"#
    );
    assert!(repointed_image_path(r"D:\somewhere\else.exe", 9).is_err());
}
