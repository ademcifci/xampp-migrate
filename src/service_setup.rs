//! Registers Apache and MariaDB as Windows services for an install that has
//! none (unpacked zip/7z, or the installer without the Control Panel's
//! Service boxes), the way the XAMPP Control Panel does, and removes only the
//! services this module created. Every refusal comes before the first change.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::discover::ServiceInfo;
use crate::error::{MigrateError, Result};
use crate::failure_logs::Server;
use crate::services::{APACHE_EXE, MYSQLD_EXE};

pub const APACHE_SERVICE: &str = "Apache2.4";
pub const MARIADB_SERVICE: &str = "mysql";
const RECORD_FILE: &str = "service-setup.json";
const START_WAIT: Duration = Duration::from_secs(60);
const STOP_WAIT: Duration = Duration::from_secs(60);
const STOP_PATIENCE: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    pub name: String,
    pub root: PathBuf,
    pub created_at: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    services: Vec<Created>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Status {
    /// The service that already runs this root's Apache / MariaDB.
    pub apache: Option<String>,
    pub mariadb: Option<String>,
    /// Program of another install that holds the standard name.
    pub apache_name_taken_by: Option<String>,
    pub mariadb_name_taken_by: Option<String>,
    /// Services Toolbox recorded for this root that still run from it.
    pub created: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub changed: Vec<String>,
    pub left: Vec<String>,
    pub message: String,
}

/// Everything that touches Windows, so tests can stand in for it.
trait Env {
    fn elevated(&self) -> bool;
    /// Operation lock and open-work checks; the result is held until done.
    fn guard(&self, root: &Path, work: &Path) -> Result<Box<dyn std::any::Any>>;
    fn services(&self) -> Result<Vec<ServiceInfo>>;
    /// Apache or MariaDB processes running from `root`.
    fn running_servers(&self, root: &Path) -> Result<Vec<String>>;
    fn httpd_test(&self, root: &Path) -> Result<()>;
    fn run(&self, program: &Path, args: &[String], cwd: &Path) -> Result<()>;
    fn start(&self, name: &str) -> Result<()>;
    fn stop(&self, name: &str) -> Result<()>;
    fn delete(&self, name: &str) -> Result<()>;
}

struct Live;

impl Env for Live {
    fn elevated(&self) -> bool {
        crate::elevation::process_is_elevated()
    }
    fn guard(&self, root: &Path, work: &Path) -> Result<Box<dyn std::any::Any>> {
        crate::safety_io::separate(root, work)?;
        crate::safety_io::require_supported_paths(root, work)?;
        let install = crate::safety_io::operation_lock(root)?;
        let work_guard = crate::work_root_guard::assert_independent_work_root_access(
            work,
            "change Windows services",
        )?;
        crate::install_registry::ensure_no_other_open_work(
            root,
            work,
            crate::install_registry::Scope::Upgrade,
        )?;
        crate::component_swap::ensure_no_component_update_open(work)?;
        crate::component_swap::ensure_no_full_upgrade_open_for(work, "changing Windows services")?;
        Ok(Box::new((install, work_guard)))
    }
    fn services(&self) -> Result<Vec<ServiceInfo>> {
        crate::discover::list_services_via_sc()
            .map_err(|e| MigrateError::Other(format!("could not list Windows services: {e}")))
    }
    fn running_servers(&self, root: &Path) -> Result<Vec<String>> {
        let mut found: Vec<String> = crate::services::processes_under(root)?
            .into_iter()
            .filter(|(_, path)| {
                let file = Path::new(path).file_name().and_then(|n| n.to_str());
                file.is_some_and(|n| n.eq_ignore_ascii_case("httpd.exe"))
            })
            .map(|(pid, _)| format!("Apache (process {pid})"))
            .collect();
        found.extend(
            crate::services::database_processes_under(root)?
                .into_iter()
                .map(|pid| format!("MariaDB (process {pid})")),
        );
        Ok(found)
    }
    fn httpd_test(&self, root: &Path) -> Result<()> {
        let httpd = root.join(APACHE_EXE);
        let conf = root.join("apache\\conf\\httpd.conf");
        let output = crate::platform::output_with_timeout(
            crate::platform::command(&httpd).args(["-t", "-f", &conf.to_string_lossy()]),
            crate::platform::SHORT_TIMEOUT,
        )
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
        if output.status.success() {
            return Ok(());
        }
        Err(MigrateError::GateBlocked(format!(
            "Apache's configuration test (httpd -t) failed, so no service was created: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )))
    }
    fn run(&self, program: &Path, args: &[String], cwd: &Path) -> Result<()> {
        let output = crate::platform::output_with_timeout(
            crate::platform::command(program)
                .args(args)
                .current_dir(cwd),
            crate::platform::SHORT_TIMEOUT,
        )
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
        if output.status.success() {
            return Ok(());
        }
        Err(MigrateError::GateBlocked(format!(
            "{} {} failed: {}{}",
            program.display(),
            args.join(" "),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )))
    }
    fn start(&self, name: &str) -> Result<()> {
        crate::services::request_service_state(name, true)?;
        crate::services::wait_for_service_state(name, true, START_WAIT)
    }
    fn stop(&self, name: &str) -> Result<()> {
        crate::services::request_service_state(name, false)?;
        crate::services::wait_for_service_state_patiently(name, false, STOP_WAIT, STOP_PATIENCE)
    }
    fn delete(&self, name: &str) -> Result<()> {
        let output = crate::platform::output_with_timeout(
            crate::platform::command("sc.exe").args(["delete", name]),
            crate::platform::SHORT_TIMEOUT,
        )
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
        if output.status.success() {
            return Ok(());
        }
        Err(MigrateError::GateBlocked(format!(
            "Windows would not delete the {name} service: {}",
            String::from_utf8_lossy(&output.stdout).trim()
        )))
    }
}

fn read_record(work: &Path) -> Result<Record> {
    match std::fs::read(work.join(RECORD_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            MigrateError::GateBlocked(format!(
                "{RECORD_FILE} can't be read ({e}); fix or delete it"
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Record::default()),
        Err(e) => Err(e.into()),
    }
}

fn write_record(work: &Path, record: &Record) -> Result<()> {
    std::fs::create_dir_all(work)?;
    crate::safety_io::atomic_write(
        &work.join(RECORD_FILE),
        &serde_json::to_vec_pretty(record).map_err(|e| MigrateError::Other(e.to_string()))?,
    )?;
    Ok(())
}

fn same_root(a: &Path, b: &Path) -> bool {
    match (
        crate::safety_io::normalized(a),
        crate::safety_io::normalized(b),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The service named `name` (any case), if there is one.
fn named<'a>(services: &'a [ServiceInfo], name: &str) -> Option<&'a ServiceInfo> {
    services.iter().find(|s| s.name.eq_ignore_ascii_case(name))
}

struct Wanted {
    label: &'static str,
    exe: &'static str,
    name: String,
}

fn servers(apache: &str, mariadb: &str) -> [Wanted; 2] {
    [
        Wanted {
            label: "Apache",
            exe: APACHE_EXE,
            name: apache.into(),
        },
        Wanted {
            label: "MariaDB",
            exe: MYSQLD_EXE,
            name: mariadb.into(),
        },
    ]
}

fn status_with(env: &dyn Env, root: &Path, work: &Path, names: [&str; 2]) -> Result<Status> {
    let list = env.services()?;
    let owned = |exe| -> Result<Option<String>> {
        let found = crate::services::owned_services(&list, root, exe)?;
        match found.len() {
            0 | 1 => Ok(found.first().map(|s| s.name.clone())),
            n => Err(MigrateError::GateBlocked(format!(
                "found {n} Windows services for {}; remove the duplicates first",
                root.join(exe).display()
            ))),
        }
    };
    let (apache, mariadb) = (owned(APACHE_EXE)?, owned(MYSQLD_EXE)?);
    let taken = |own: &Option<String>, name: &str| {
        named(&list, name)
            .filter(|s| own.as_deref() != Some(s.name.as_str()))
            .map(|s| s.image_path.clone())
    };
    Ok(Status {
        apache_name_taken_by: taken(&apache, names[0]),
        mariadb_name_taken_by: taken(&mariadb, names[1]),
        apache,
        mariadb,
        created: read_record(work)?
            .services
            .into_iter()
            .filter(|c| same_root(&c.root, root))
            .filter(|c| {
                named(&list, &c.name).is_some_and(|s| crate::services::service_runs_from(s, root))
            })
            .map(|c| c.name)
            .collect(),
    })
}

fn require_elevated(env: &dyn Env, action: &str) -> Result<()> {
    if env.elevated() {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "{action} needs administrator rights; restart XAMPP Toolbox as administrator and try again"
    )))
}

/// Stops and deletes what this run created and drops it from the record.
fn undo(
    env: &dyn Env,
    work: &Path,
    record: &mut Record,
    made: &[&Wanted],
    error: MigrateError,
) -> MigrateError {
    let mut failed = Vec::new();
    for server in made.iter().rev() {
        let _ = env.stop(&server.name);
        if env.delete(&server.name).is_ok() {
            record.services.retain(|c| c.name != server.name);
        } else {
            failed.push(server.name.as_str());
        }
    }
    if let Err(e) = write_record(work, record) {
        return e;
    }
    if !failed.is_empty() {
        let names = failed.join(", ");
        return MigrateError::GateBlocked(format!(
            "{error}\n\nCould not remove {names}; the services are still recorded. Use Remove services or `sc delete <service name>` for each one."
        ));
    }
    match error {
        MigrateError::GateBlocked(m) => MigrateError::GateBlocked(format!(
            "{m}\n\nThe services this run created were removed again."
        )),
        other => other,
    }
}

fn install_with(env: &dyn Env, root: &Path, work: &Path, names: [&str; 2]) -> Result<Report> {
    require_elevated(env, "Installing Windows services")?;
    let _guard = env.guard(root, work)?;
    for exe in [APACHE_EXE, MYSQLD_EXE, "mysql\\bin\\my.ini"] {
        if !root.join(exe).is_file() {
            return Err(MigrateError::GateBlocked(format!(
                "{} is missing, so this isn't a complete XAMPP folder",
                root.join(exe).display()
            )));
        }
    }
    let running = env.running_servers(root)?;
    if !running.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "{} running from {}. Stop Apache and MariaDB in the XAMPP Control Panel first, then try again",
            running.join(", "),
            root.display()
        )));
    }
    let list = env.services()?;
    let mut todo = Vec::new();
    // The service to start for each server: its own existing one, or the one created below.
    let mut actual: Vec<String> = Vec::new();
    for server in servers(names[0], names[1]) {
        match crate::services::owned_services(&list, root, server.exe)?.len() {
            0 => {
                if let Some(other) = named(&list, &server.name) {
                    return Err(MigrateError::GateBlocked(format!(
                        "A Windows service named {} already exists and runs {}, not this install's {}",
                        other.name, other.image_path, server.label
                    )));
                }
                actual.push(server.name.clone());
                todo.push(server);
            }
            1 => actual.push(
                crate::services::owned_services(&list, root, server.exe)?[0]
                    .name
                    .clone(),
            ),
            n => {
                return Err(MigrateError::GateBlocked(format!(
                    "found {n} Windows services for {}; remove the duplicates first",
                    root.join(server.exe).display()
                )))
            }
        }
    }
    env.httpd_test(root)?;

    let mut record = read_record(work)?;
    let mut made: Vec<&Wanted> = Vec::new();
    for server in &todo {
        let (program, args, cwd) = if server.exe == APACHE_EXE {
            (
                root.join(APACHE_EXE),
                vec![
                    "-k".into(),
                    "install".into(),
                    "-n".into(),
                    server.name.clone(),
                ],
                root.join("apache\\bin"),
            )
        } else {
            (
                root.join(MYSQLD_EXE),
                vec![
                    "--install".into(),
                    server.name.clone(),
                    format!(
                        "--defaults-file={}",
                        root.join("mysql\\bin\\my.ini").display()
                    ),
                ],
                root.join("mysql\\bin"),
            )
        };
        // A created-but-unrecorded service is the one thing a rerun can't see.
        if let Err(e) = env.run(&program, &args, &cwd) {
            return Err(undo(env, work, &mut record, &made, e));
        }
        made.push(server);
        record.services.push(Created {
            name: server.name.clone(),
            root: root.to_path_buf(),
            created_at: chrono::Utc::now().to_rfc3339(),
        });
        write_record(work, &record)?;
    }
    // MariaDB first, as the Control Panel's own order would have it.
    let started = [(&actual[1], Server::MariaDb), (&actual[0], Server::Apache)]
        .into_iter()
        .try_for_each(|(name, log)| {
            env.start(name).map_err(|e| {
                crate::failure_logs::append_error(
                    MigrateError::GateBlocked(format!("{name} did not start: {e}")),
                    root,
                    &[log],
                )
            })
        });
    if let Err(e) = started {
        return Err(undo(env, work, &mut record, &made, e));
    }
    crate::services::resolve_services_from_list(&env.services()?, root)?;
    Ok(Report {
        changed: made.iter().map(|s| s.name.clone()).collect(),
        left: vec![],
        message: if made.is_empty() {
            "Apache and MariaDB already run as Windows services; nothing to do.".into()
        } else {
            format!(
                "Installed {} as Windows services; both are running and start with Windows.",
                made.iter()
                    .map(|s| s.label)
                    .collect::<Vec<_>>()
                    .join(" and ")
            )
        },
    })
}

fn remove_with(env: &dyn Env, root: &Path, work: &Path) -> Result<Report> {
    require_elevated(env, "Removing Windows services")?;
    let _guard = env.guard(root, work)?;
    let mut record = read_record(work)?;
    let list = env.services()?;
    let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut record.services)
        .into_iter()
        .partition(|c| same_root(&c.root, root));
    record.services = others;
    // Only what still runs from this root; Apache before MariaDB.
    let (mut ours, gone): (Vec<_>, Vec<_>) = mine.into_iter().partition(|c| {
        named(&list, &c.name).is_some_and(|s| crate::services::service_runs_from(s, root))
    });
    ours.sort_by_key(|c| {
        !named(&list, &c.name).is_some_and(|s| s.image_path.to_lowercase().contains("httpd.exe"))
    });
    let save = |pending: &[Created]| {
        write_record(
            work,
            &Record {
                services: record.services.iter().chain(pending).cloned().collect(),
            },
        )
    };
    let mut pending = ours.clone();
    let mut removed = Vec::new();
    save(&pending)?;
    for c in &ours {
        env.stop(&c.name).and_then(|()| env.delete(&c.name))?;
        removed.push(c.name.clone());
        pending.remove(0);
        save(&pending)?;
    }
    let left: Vec<String> = gone.into_iter().map(|c| c.name).collect();
    Ok(Report {
        message: format!(
            "Removed {}. Left alone: {}. Apache and MariaDB are stopped. Start them from the XAMPP Control Panel, or use Install as services again; upgrades and switches need them as services.",
            if removed.is_empty() {
                "nothing".into()
            } else {
                removed.join(", ")
            },
            if left.is_empty() {
                "every service XAMPP Toolbox didn't create".into()
            } else {
                format!(
                    "{} (no longer a service from this install)",
                    left.join(", ")
                )
            }
        ),
        changed: removed,
        left,
    })
}

pub fn status(root: &Path, work: &Path) -> Result<Status> {
    status_with(&Live, root, work, [APACHE_SERVICE, MARIADB_SERVICE])
}

pub fn install(root: &Path, work: &Path) -> Result<Report> {
    install_with(&Live, root, work, [APACHE_SERVICE, MARIADB_SERVICE])
}

pub fn remove(root: &Path, work: &Path) -> Result<Report> {
    remove_with(&Live, root, work)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        root: PathBuf,
        elevated: bool,
        guard_error: bool,
        running: Vec<String>,
        httpd_fails: bool,
        fail_start: Option<&'static str>,
        fail_run: Option<&'static str>,
        fail_delete: Option<&'static str>,
        services: RefCell<Vec<ServiceInfo>>,
        calls: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(root: &Path) -> Self {
            for exe in [APACHE_EXE, MYSQLD_EXE, "mysql\\bin\\my.ini"] {
                let path = root.join(exe);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "x").unwrap();
            }
            Fake {
                root: root.to_path_buf(),
                elevated: true,
                guard_error: false,
                running: vec![],
                httpd_fails: false,
                fail_start: None,
                fail_run: None,
                fail_delete: None,
                services: RefCell::default(),
                calls: RefCell::default(),
            }
        }
        fn add(&self, name: &str, image: String) {
            self.services.borrow_mut().push(ServiceInfo {
                name: name.into(),
                state: "STOPPED".into(),
                image_path: image,
            });
        }
        fn add_own(&self, name: &str, exe: &str) {
            self.add(name, format!("\"{}\"", self.root.join(exe).display()));
        }
        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
        fn runs(&self) -> usize {
            self.calls().iter().filter(|c| c.starts_with("run")).count()
        }
        fn log(&self, what: String) {
            self.calls.borrow_mut().push(what);
        }
    }

    impl Env for Fake {
        fn elevated(&self) -> bool {
            self.elevated
        }
        fn guard(&self, _: &Path, _: &Path) -> Result<Box<dyn std::any::Any>> {
            if self.guard_error {
                return Err(MigrateError::GateBlocked("an update is open".into()));
            }
            Ok(Box::new(()))
        }
        fn services(&self) -> Result<Vec<ServiceInfo>> {
            Ok(self.services.borrow().clone())
        }
        fn running_servers(&self, _: &Path) -> Result<Vec<String>> {
            Ok(self.running.clone())
        }
        fn httpd_test(&self, _: &Path) -> Result<()> {
            if self.httpd_fails {
                return Err(MigrateError::GateBlocked("httpd -t failed".into()));
            }
            Ok(())
        }
        fn run(&self, program: &Path, args: &[String], _: &Path) -> Result<()> {
            self.log(format!("run {} {}", program.display(), args.join(" ")));
            if self.fail_run.is_some_and(|n| args.iter().any(|a| a == n)) {
                return Err(MigrateError::GateBlocked("create refused".into()));
            }
            let (name, exe) = if args[0] == "-k" {
                (args[3].clone(), APACHE_EXE)
            } else {
                (args[1].clone(), MYSQLD_EXE)
            };
            self.add_own(&name, exe);
            Ok(())
        }
        fn start(&self, name: &str) -> Result<()> {
            self.log(format!("start {name}"));
            if self.fail_start == Some(name) {
                return Err(MigrateError::Other("boom".into()));
            }
            Ok(())
        }
        fn stop(&self, name: &str) -> Result<()> {
            self.log(format!("stop {name}"));
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<()> {
            self.log(format!("delete {name}"));
            if self.fail_delete == Some(name) {
                return Err(MigrateError::Other("delete refused".into()));
            }
            self.services.borrow_mut().retain(|s| s.name != name);
            Ok(())
        }
    }

    const NAMES: [&str; 2] = ["XtbApache", "XtbMysql"];

    struct Dirs {
        base: PathBuf,
        root: PathBuf,
        work: PathBuf,
    }

    impl Dirs {
        fn new() -> Self {
            let base =
                std::env::temp_dir().join(format!("svcsetup-{:016x}", rand::random::<u64>()));
            Dirs {
                root: base.join("xampp"),
                work: base.join("work"),
                base,
            }
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn every_refusal_comes_before_any_command() {
        let d = Dirs::new();
        let (root, work) = (&d.root, &d.work);
        let mut cases: Vec<(&str, Fake)> = vec![];
        let mut f = Fake::new(root);
        f.elevated = false;
        cases.push(("administrator", f));
        let mut f = Fake::new(root);
        f.guard_error = true;
        cases.push(("update is open", f));
        let mut f = Fake::new(root);
        f.running = vec!["Apache (process 4)".into()];
        cases.push(("Control Panel", f));
        let f = Fake::new(root);
        f.add("XtbMysql", r"C:\other\mysqld.exe".into());
        cases.push((r"C:\other\mysqld.exe", f));
        let mut f = Fake::new(root);
        f.httpd_fails = true;
        cases.push(("httpd -t", f));
        for (expect, fake) in cases {
            let err = install_with(&fake, root, work, NAMES).unwrap_err();
            assert!(matches!(err, MigrateError::GateBlocked(_)), "{err}");
            assert!(err.to_string().contains(expect), "{expect}: {err}");
            assert!(fake.calls().is_empty(), "{expect}: {:?}", fake.calls());
            assert!(!work.join(RECORD_FILE).exists());
        }
        let fake = Fake::new(root);
        std::fs::remove_file(root.join(MYSQLD_EXE)).unwrap();
        let err = install_with(&fake, root, work, NAMES).unwrap_err();
        assert!(err.to_string().contains("mysqld.exe"), "{err}");
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn install_creates_records_starts_and_verifies() {
        let d = Dirs::new();
        let fake = Fake::new(&d.root);
        let report = install_with(&fake, &d.root, &d.work, NAMES).unwrap();
        assert_eq!(report.changed, ["XtbApache", "XtbMysql"]);
        let calls = fake.calls();
        assert!(calls[0].contains("-k install -n XtbApache"), "{calls:?}");
        assert!(
            calls[1].contains("--install XtbMysql --defaults-file="),
            "{calls:?}"
        );
        assert_eq!(calls[2..], ["start XtbMysql", "start XtbApache"]);
        assert_eq!(read_record(&d.work).unwrap().services.len(), 2);
        let status = status_with(&fake, &d.root, &d.work, NAMES).unwrap();
        assert_eq!(status.apache.as_deref(), Some("XtbApache"));
        assert_eq!(status.created, ["XtbApache", "XtbMysql"]);
    }

    #[test]
    fn failed_start_deletes_only_what_this_run_created() {
        let d = Dirs::new();
        let mut fake = Fake::new(&d.root);
        fake.add_own("ControlPanelApache", APACHE_EXE);
        fake.fail_start = Some("XtbMysql");
        let err = install_with(&fake, &d.root, &d.work, NAMES).unwrap_err();
        assert!(err.to_string().contains("boom") && err.to_string().contains("removed again"));
        assert_eq!(fake.runs(), 1);
        assert!(fake.calls().contains(&"delete XtbMysql".to_string()));
        assert!(!fake
            .calls()
            .iter()
            .any(|c| c.contains("ControlPanelApache")));
        assert_eq!(fake.services.borrow().len(), 1);
        assert!(read_record(&d.work).unwrap().services.is_empty());
    }

    #[test]
    fn failed_cleanup_reports_and_keeps_the_service() {
        let d = Dirs::new();
        let mut fake = Fake::new(&d.root);
        fake.fail_start = Some("XtbMysql");
        fake.fail_delete = Some("XtbMysql");
        let err = install_with(&fake, &d.root, &d.work, NAMES)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Could not remove XtbMysql") && err.contains("still recorded"));
        assert_eq!(
            read_record(&d.work)
                .unwrap()
                .services
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["XtbMysql"]
        );
    }

    #[test]
    fn rerun_after_interruption_skips_existing() {
        let d = Dirs::new();
        let fake = Fake::new(&d.root);
        fake.add_own("XtbApache", APACHE_EXE); // created, then the app died
        let report = install_with(&fake, &d.root, &d.work, NAMES).unwrap();
        assert_eq!(report.changed, ["XtbMysql"]);
        assert_eq!(fake.runs(), 1);
    }

    #[test]
    fn remove_touches_only_recorded_services_pointing_at_this_root() {
        let d = Dirs::new();
        let fake = Fake::new(&d.root);
        install_with(&fake, &d.root, &d.work, NAMES).unwrap();
        fake.add_own("ControlPanelMysql", MYSQLD_EXE); // not recorded
        let mut record = read_record(&d.work).unwrap();
        record.services.push(Created {
            name: "ElsewhereSvc".into(),
            root: PathBuf::from(r"C:\elsewhere"),
            created_at: String::new(),
        });
        write_record(&d.work, &record).unwrap();
        fake.calls.borrow_mut().clear();
        let report = remove_with(&fake, &d.root, &d.work).unwrap();
        assert_eq!(report.changed, ["XtbApache", "XtbMysql"]);
        assert!(
            report.message.contains("Apache and MariaDB are stopped")
                && report.message.contains("XAMPP Control Panel")
                && report.message.contains("Install as services again"),
            "{}",
            report.message
        );
        assert_eq!(
            fake.calls(),
            [
                "stop XtbApache",
                "delete XtbApache",
                "stop XtbMysql",
                "delete XtbMysql"
            ]
        );
        assert_eq!(fake.services.borrow().len(), 1);
        let left = read_record(&d.work).unwrap().services;
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, "ElsewhereSvc");
        let mut denied = Fake::new(&d.root);
        denied.guard_error = true;
        assert!(remove_with(&denied, &d.root, &d.work).is_err());
        assert!(denied.calls().is_empty());
    }

    #[test]
    fn an_existing_service_under_another_name_is_the_one_started() {
        let d = Dirs::new();
        let fake = Fake::new(&d.root);
        fake.add_own("Apache2.4-old", APACHE_EXE);
        let report = install_with(&fake, &d.root, &d.work, NAMES).unwrap();
        assert_eq!(report.changed, ["XtbMysql"]);
        let calls = fake.calls();
        assert_eq!(fake.runs(), 1);
        assert_eq!(calls[1..], ["start XtbMysql", "start Apache2.4-old"]);
        assert!(!calls.iter().any(|c| c.contains("XtbApache")));
    }

    #[test]
    fn a_failed_second_create_removes_the_first_and_its_record() {
        let d = Dirs::new();
        let mut fake = Fake::new(&d.root);
        fake.fail_run = Some("XtbMysql");
        let err = install_with(&fake, &d.root, &d.work, NAMES).unwrap_err();
        assert!(
            err.to_string().contains("create refused") && err.to_string().contains("removed again")
        );
        assert!(fake.calls().contains(&"delete XtbApache".to_string()));
        assert!(fake.services.borrow().is_empty());
        assert!(read_record(&d.work).unwrap().services.is_empty());
        assert!(!fake.calls().iter().any(|c| c.starts_with("start")));
    }

    struct Cleanup(Vec<String>);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            for name in self.0.iter().rev() {
                let _ = Live.stop(name);
                let _ = Live.delete(name);
            }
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
    #[ignore = "requires an administrator token and XAMPP_TOOLBOX_TEST_VENDOR_ROOT; creates and removes two uniquely named disposable services"]
    fn real_services_install_run_and_remove() {
        crate::elevation::require_elevated("Disposable service-setup qualification").unwrap();
        let vendor = PathBuf::from(std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT").unwrap());
        let token = format!("{:016x}", rand::random::<u64>());
        let base = std::env::current_dir()
            .unwrap()
            .join(".local-work")
            .join(format!("service-setup-{token}"));
        let (root, work) = (base.join("xampp"), base.join("work"));
        let names = [
            format!("XtbSetupApache{token}"),
            format!("XtbSetupMaria{token}"),
        ];
        let mut cleanup = Cleanup(vec![]);
        // Only the programs and the vendor's tiny backup datadir, never a whole XAMPP.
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
        for dir in ["apache/conf", "apache/logs", "htdocs"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let (http, db) = (free_port(), free_port());
        let fwd = root
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        std::fs::write(
            root.join("apache/conf/httpd.conf"),
            format!(
                "ServerRoot \"{fwd}/apache\"\nListen 127.0.0.1:{http}\nServerName localhost\n\
                 LoadModule authz_core_module modules/mod_authz_core.so\nDocumentRoot \"{fwd}/htdocs\"\n\
                 ErrorLog \"{fwd}/apache/logs/error.log\"\nPidFile \"{fwd}/apache/logs/httpd.pid\"\n"
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("mysql/bin/my.ini"),
            format!("[mysqld]\nbasedir=\"{fwd}/mysql\"\ndatadir=\"{fwd}/mysql/data\"\nport={db}\nbind-address=127.0.0.1\nskip-name-resolve\n"),
        )
        .unwrap();
        cleanup.0 = names.to_vec();
        let n = [names[0].as_str(), names[1].as_str()];
        install_with(&Live, &root, &work, n).unwrap();
        for name in n {
            assert!(crate::services::service_running(name).unwrap(), "{name}");
        }
        assert!(!status_with(&Live, &root, &work, n)
            .unwrap()
            .created
            .is_empty());
        remove_with(&Live, &root, &work).unwrap();
        let list = crate::discover::list_services_via_sc().unwrap();
        assert!(n.iter().all(|name| named(&list, name).is_none()));
        cleanup.0.clear();
    }
}
