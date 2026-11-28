//! Starting and stopping an install's MariaDB (plan §5.7): the Windows service
//! for a real install, a process this app owns for a test instance. Also adds
//! a MariaDB to a test instance.
//!
//! A test instance's MariaDB is built from the source's programs and XAMPP's
//! empty-data template (`mysql\backup`), never from the source's live data:
//! nothing here connects to, backs up or copies a real install's database.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::error::{MigrateError, Result};
use crate::php_update::prepare::{copy_tree, dir_reference_forms, rewrite_dir_references};

/// Next to the PHP test instance's marker; its presence makes the switch use
/// `InstanceMariaDb` instead of the service.
pub const MARKER_FILE: &str = "xampp-toolbox-test-instance-mariadb.json";
const PROCESS_FILE: &str = "xampp-toolbox-test-instance-mysqld.json";

const START_TIMEOUT: Duration = Duration::from_secs(120);
/// A slow shutdown of a large buffer pool takes a while; the process is only
/// forced after this.
const STOP_TIMEOUT: Duration = Duration::from_secs(300);
const SERVICE_TIMEOUT: Duration = Duration::from_secs(300);
/// While the service reports it's still stopping or starting: the switch's
/// slow shutdown (`innodb_fast_shutdown = 0`) purges and merges everything
/// first, which on a large database outlasts `SERVICE_TIMEOUT`.
const SERVICE_PENDING_LIMIT: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbInstance {
    pub port: u16,
    pub created_at: DateTime<Utc>,
}

pub fn load(root: &Path) -> Option<DbInstance> {
    serde_json::from_slice(&std::fs::read(root.join(MARKER_FILE)).ok()?).ok()
}

/// Gives an existing test instance (`php test-instance create`) its own
/// MariaDB on `127.0.0.1:<port>`: the source's `mysql` folder without `data`,
/// a data folder copied from XAMPP's empty template, and `my.ini` pointing at
/// the copy. Reads the source only.
pub fn add_to_test_instance(root: &Path, port: u16) -> Result<DbInstance> {
    let root = &std::path::absolute(root)?;
    let instance = crate::php_update::test_instance::load(root).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "{} isn't a test instance; create one with `php test-instance create` first",
            root.display()
        ))
    })?;
    if load(root).is_some() {
        return Err(MigrateError::GateBlocked(
            "this test instance already has a MariaDB".into(),
        ));
    }
    if port < 1024 || port == 3306 || port == instance.port || Some(port) == instance.ssl_port {
        return Err(MigrateError::GateBlocked(format!(
            "choose a free port from 1024 up for the test MariaDB, not {port}"
        )));
    }
    let source = instance.source.join("mysql");
    let template = source.join("backup");
    if !template.join("mysql").is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "{} has no XAMPP data template (mysql\\backup); a test MariaDB is only made from that template, never from live data",
            source.display()
        )));
    }
    let dest = root.join("mysql");
    if dest.join("bin").exists() || dest.join("data").exists() {
        return Err(MigrateError::GateBlocked(format!(
            "{} already has MariaDB files",
            dest.display()
        )));
    }
    std::fs::create_dir_all(&dest)?;
    for entry in std::fs::read_dir(&source)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().eq_ignore_ascii_case("data") {
            continue;
        }
        crate::jobs::report_progress(&format!("Copying mysql\\{}", name.to_string_lossy()));
        copy_tree(&entry.path(), &dest.join(&name))?;
    }
    crate::jobs::report_progress("Creating the test data folder from XAMPP's template");
    copy_tree(&template, &dest.join("data"))?;
    // InnoDB's temporary tablespace is recreated on start.
    let _ = std::fs::remove_file(dest.join("data").join("ibtmp1"));

    let ini = dest.join("bin").join("my.ini");
    let text = std::fs::read_to_string(&ini)?;
    let isolated = isolate_my_ini(&text, &instance.source, root, port)?;
    std::fs::write(&ini, isolated)?;

    let db = DbInstance {
        port,
        created_at: Utc::now(),
    };
    crate::safety_io::atomic_write(&root.join(MARKER_FILE), &serde_json::to_vec_pretty(&db)?)?;
    Ok(db)
}

/// The instance's `my.ini`: every reference to the source folder points at
/// the copy, every `port` is `port`, and the server listens on 127.0.0.1 only.
/// Refuses if an active line still names the source afterwards.
pub(crate) fn isolate_my_ini(text: &str, source: &Path, dest: &Path, port: u16) -> Result<String> {
    let forms = dir_reference_forms(source);
    let dest_fwd = dest.display().to_string().replace('\\', "/");
    let mut out = String::new();
    let mut saw_mysqld = false;
    for line in text.lines() {
        let line = rewrite_dir_references(line, &forms, &dest_fwd);
        let trimmed = line.trim_start();
        let lower = trimmed.to_ascii_lowercase();
        let key = lower
            .split('=')
            .next()
            .unwrap_or("")
            .trim()
            .replace('_', "-");
        if !lower.starts_with('#')
            && !lower.starts_with(';')
            && lower.contains('=')
            && key == "port"
        {
            out.push_str(&format!("port = {port}\n"));
        } else if key.trim_start_matches(['#', ';', ' ', '\t']) == "bind-address" {
            // Dropped, commented or not; exactly one is added under [mysqld].
        } else {
            out.push_str(&line);
            out.push('\n');
        }
        if lower.trim_end() == "[mysqld]" && !saw_mysqld {
            saw_mysqld = true;
            out.push_str("bind-address = 127.0.0.1\n");
        }
    }
    if !saw_mysqld {
        return Err(MigrateError::GateBlocked(
            "my.ini has no [mysqld] section; the test MariaDB can't be isolated".into(),
        ));
    }
    if out.lines().any(|l| super::ini::names_dir(l, source)) {
        return Err(MigrateError::GateBlocked(
            "the test MariaDB's my.ini would still name the source install; refusing to create it"
                .into(),
        ));
    }
    Ok(out)
}

/// Starting and stopping an install's MariaDB.
pub trait DbControl {
    fn start(&self) -> Result<()>;
    /// A clean shutdown, waiting until the server has gone.
    fn stop(&self) -> Result<()>;
    fn is_running(&self) -> bool;
    /// `is_running`, with "couldn't tell" as an error rather than "no".
    fn running_state(&self) -> Result<bool> {
        Ok(self.is_running())
    }
    fn describe(&self) -> String;
}

/// A test instance's MariaDB, run as `mysqld.exe --defaults-file=<its my.ini>`
/// and tracked by PID and creation time so a reused PID is never touched.
pub struct InstanceMariaDb {
    pub root: PathBuf,
    pub port: u16,
    /// For `mysqladmin shutdown` when the instance's root has a password.
    pub root_password: Option<String>,
}

impl InstanceMariaDb {
    pub fn for_root(root: &Path) -> Option<Self> {
        // Absolute: the server runs from mysql\bin, so a relative
        // --defaults-file would name the wrong file.
        let root = std::path::absolute(root).ok()?;
        Some(Self {
            port: load(&root)?.port,
            root,
            root_password: None,
        })
    }

    fn mysqld(&self) -> PathBuf {
        self.root.join("mysql").join("bin").join("mysqld.exe")
    }

    fn ini(&self) -> PathBuf {
        self.root.join("mysql").join("bin").join("my.ini")
    }

    fn process_file(&self) -> PathBuf {
        self.root.join(PROCESS_FILE)
    }

    fn owned(&self) -> Option<crate::owned_process::OwnedProcess> {
        crate::owned_process::OwnedProcess::load(&self.process_file()).filter(|p| p.matches())
    }
}

impl DbControl for InstanceMariaDb {
    fn start(&self) -> Result<()> {
        if self.is_running() {
            return Ok(());
        }
        if let Some(holder) = crate::ports::port_holder(self.port) {
            return Err(MigrateError::GateBlocked(
                crate::ports::port_in_use_message(self.port, &holder),
            ));
        }
        let child = crate::platform::command(self.mysqld())
            .arg(format!("--defaults-file={}", self.ini().display()))
            .current_dir(self.root.join("mysql").join("bin"))
            .env_remove("MYSQL_PWD")
            .env_remove("XAMPP_TOOLBOX_DB_PASSWORD")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| MigrateError::ToolMissing(format!("{}: {e}", self.mysqld().display())))?;
        let startup = crate::owned_process::StartupChild::new(child, self.process_file());
        let process = crate::owned_process::OwnedProcess::capture(
            startup.child.id(),
            &self.mysqld(),
            &self.ini(),
        )?;
        process.save(&self.process_file())?;
        let log = self.root.join("mysql").join("data").join("mysql_error.log");
        let deadline = Instant::now() + START_TIMEOUT;
        while crate::ports::is_port_free(self.port) {
            if !process.matches() {
                let _ = std::fs::remove_file(self.process_file());
                return Err(MigrateError::GateBlocked(
                    crate::failure_logs::append_paths(
                        &format!(
                            "the test MariaDB exited while starting; see {}",
                            log.display()
                        ),
                        std::slice::from_ref(&log),
                    ),
                ));
            }
            if Instant::now() > deadline {
                let _ = process.stop();
                return Err(MigrateError::GateBlocked(
                    crate::failure_logs::append_paths(
                        &format!(
                            "the test MariaDB didn't open port {} in time; see {}",
                            self.port,
                            log.display()
                        ),
                        std::slice::from_ref(&log),
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if !process.owns_port(self.port) {
            let _ = process.stop();
            return Err(MigrateError::GateBlocked(format!(
                "something else answered on port {}, not the test MariaDB",
                self.port
            )));
        }
        startup.commit();
        Ok(())
    }

    fn stop(&self) -> Result<()> {
        let Some(process) = self.owned() else {
            let _ = std::fs::remove_file(self.process_file());
            return Ok(());
        };
        let mut admin =
            crate::platform::command(self.root.join("mysql").join("bin").join("mysqladmin.exe"));
        let _defaults = crate::production_endpoints::configure_client(
            &mut admin,
            &self.root,
            self.root_password.as_deref(),
        )?;
        admin
            .arg("shutdown")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let asked =
            crate::platform::output_with_timeout(&mut admin, crate::platform::PROBE_TIMEOUT)
                .is_ok_and(|o| o.status.success());
        let deadline = Instant::now() + if asked { STOP_TIMEOUT } else { Duration::ZERO };
        while process.matches() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
        }
        if process.matches() {
            // Only this instance's own tracked process; never a forced stop
            // of anything else.
            process.stop()?;
            let _ = std::fs::remove_file(self.process_file());
            return Err(MigrateError::GateBlocked(if asked {
                "the test MariaDB didn't shut down cleanly in time and was stopped forcibly".into()
            } else {
                "mysqladmin shutdown was refused (does the instance's root have a password?); the test MariaDB was stopped forcibly".into()
            }));
        }
        let _ = std::fs::remove_file(self.process_file());
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.owned().is_some()
    }

    fn describe(&self) -> String {
        format!(
            "test instance MariaDB on 127.0.0.1:{} ({})",
            self.port,
            self.root.display()
        )
    }
}

/// A real install's MariaDB Windows service.
pub struct ServiceMariaDb {
    pub name: String,
}

impl DbControl for ServiceMariaDb {
    fn start(&self) -> Result<()> {
        crate::elevation::require_elevated("Starting MariaDB")?;
        crate::services::request_service_state(&self.name, true)?;
        crate::services::wait_for_service_state_patiently(
            &self.name,
            true,
            SERVICE_TIMEOUT,
            SERVICE_PENDING_LIMIT,
        )
    }

    fn stop(&self) -> Result<()> {
        crate::elevation::require_elevated("Stopping MariaDB")?;
        crate::services::request_service_state(&self.name, false)?;
        crate::services::wait_for_service_state_patiently(
            &self.name,
            false,
            SERVICE_TIMEOUT,
            SERVICE_PENDING_LIMIT,
        )
    }

    fn is_running(&self) -> bool {
        self.running_state().unwrap_or(false)
    }

    fn running_state(&self) -> Result<bool> {
        let all = crate::discover::list_services_via_sc().map_err(|e| {
            MigrateError::GateBlocked(format!(
                "couldn't read the state of the {} service ({e}); nothing was changed",
                self.name
            ))
        })?;
        checked_service_running(&all, &self.name)
    }

    fn describe(&self) -> String {
        format!("Windows service {}", self.name)
    }
}

fn checked_service_running(services: &[crate::discover::ServiceInfo], name: &str) -> Result<bool> {
    let service = services.iter().find(|s| s.name == name).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "MariaDB service {name} disappeared; its stopped state could not be confirmed"
        ))
    })?;
    match service.state.to_ascii_lowercase().as_str() {
        "running" => Ok(true),
        "stopped" => Ok(false),
        state => Err(MigrateError::GateBlocked(format!(
            "MariaDB service {name} is {state}; wait for RUNNING or STOPPED before retrying"
        ))),
    }
}

/// The instance process when `root` is a test instance with a MariaDB,
/// otherwise the install's own service.
pub fn for_install(root: &Path) -> Result<Box<dyn DbControl>> {
    if let Some(instance) = InstanceMariaDb::for_root(root) {
        return Ok(Box::new(instance));
    }
    let services = crate::discover::list_services_via_sc()?;
    let name = crate::services::find_owned_service(&services, root, "mysql\\bin\\mysqld.exe")?;
    Ok(Box::new(ServiceMariaDb { name }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_missing_or_unknown_service_is_never_treated_as_stopped() {
        for state in [
            "start pending",
            "stop pending",
            "paused",
            "unknown",
            "START_PENDING",
        ] {
            let services = [crate::discover::ServiceInfo {
                name: "mysql".into(),
                state: state.into(),
                image_path: String::new(),
            }];
            assert!(
                checked_service_running(&services, "mysql").is_err(),
                "{state}"
            );
        }
        assert!(checked_service_running(&[], "mysql").is_err());
        for (state, running) in [("running", true), ("stopped", false)] {
            let services = [crate::discover::ServiceInfo {
                name: "mysql".into(),
                state: state.into(),
                image_path: String::new(),
            }];
            assert_eq!(
                checked_service_running(&services, "mysql").unwrap(),
                running
            );
        }
    }

    const STOCK: &str = "[client]\n# password = your_password\nport=3306\nsocket=\"D:/xampp/mysql/mysql.sock\"\n\n\
        [mysqld]\nport= 3306\nsocket=\"D:/xampp/mysql/mysql.sock\"\nbasedir=\"D:/xampp/mysql\"\ntmpdir=\"D:/xampp/tmp\"\n\
        datadir=\"D:/xampp/mysql/data\"\n# bind-address=\"127.0.0.1\"\nplugin_dir=\"D:/xampp/mysql/lib/plugin/\"\n\
        innodb_data_home_dir=\"D:/xampp/mysql/data\"\n[mysqldump]\nmax_allowed_packet=16M\n";

    #[test]
    fn instance_my_ini_names_only_the_copy_and_loopback() {
        let out =
            isolate_my_ini(STOCK, Path::new(r"D:\xampp"), Path::new(r"C:\t\inst"), 3308).unwrap();
        assert!(!out.to_ascii_lowercase().contains("d:/xampp"), "{out}");
        assert!(out.contains("datadir=\"C:/t/inst/mysql/data\""), "{out}");
        assert!(out.contains("tmpdir=\"C:/t/inst/tmp\""), "{out}");
        assert_eq!(
            out.matches("port = 3308").count(),
            2,
            "client and server: {out}"
        );
        assert!(!out.contains("3306"));
        assert_eq!(out.matches("bind-address").count(), 1);
        assert!(out.contains("[mysqld]\nbind-address = 127.0.0.1\n"));
        assert!(
            out.contains("# password = your_password"),
            "other comments stay"
        );
    }

    #[test]
    fn instance_my_ini_refuses_leftover_source_paths_and_missing_server_group() {
        // A drive-relative path on another drive is deliberately left alone by
        // the rewrite, so it must be caught here.
        let odd = "[mysqld]\ndatadir = \"D:/xampp/mysql/data\"\nlog_error = \"\\xampp\\mysql\\data\\err.log\"\n";
        assert!(
            isolate_my_ini(odd, Path::new(r"D:\xampp"), Path::new(r"C:\t\inst"), 3308).is_ok(),
            "drive-relative on the same name is rewritten"
        );
        assert!(isolate_my_ini(
            "[client]\nport=3306\n",
            Path::new(r"D:\xampp"),
            Path::new(r"C:\t\inst"),
            3308
        )
        .is_err());
    }

    #[test]
    fn adding_needs_a_test_instance_and_a_template() {
        let base = std::env::temp_dir().join(format!(
            "xampp-mariadb-instance-{:016x}",
            rand::random::<u64>()
        ));
        let plain = base.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert!(add_to_test_instance(&plain, 3308)
            .unwrap_err()
            .to_string()
            .contains("isn't a test instance"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
