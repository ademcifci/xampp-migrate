//! Read-only server inventory. Process and service identity is matched by
//! executable path, never by a familiar name or a port alone.
use serde::Serialize;
use std::path::{Path, PathBuf};

use crate::component_service::{ServiceManager, WindowsServices};
use crate::error::{MigrateError, Result};

#[cfg(test)]
#[path = "modules_action_tests.rs"]
mod action_tests;
#[cfg(test)]
#[path = "modules_tests.rs"]
mod tests;

#[derive(Debug, Clone)]
struct Process {
    pid: u32,
    parent_pid: u32,
    name: String,
    path: Option<PathBuf>,
}

#[cfg(windows)]
fn processes() -> std::io::Result<Vec<Process>> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    unsafe {
        let handle = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut result = Vec::new();
        let mut ok = Process32FirstW(handle, &mut entry);
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            CloseHandle(handle);
            return Err(err);
        }
        while ok != 0 {
            let end = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            result.push(Process {
                pid: entry.th32ProcessID,
                parent_pid: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&entry.szExeFile[..end]),
                path: crate::owned_process::executable_path_for_pid(entry.th32ProcessID),
            });
            ok = Process32NextW(handle, &mut entry);
        }
        let err = std::io::Error::last_os_error();
        CloseHandle(handle);
        // ERROR_NO_MORE_FILES is the normal end of the snapshot.
        if err.raw_os_error() != Some(18) {
            return Err(err);
        }
        Ok(result)
    }
}
#[cfg(not(windows))]
fn processes() -> std::io::Result<Vec<Process>> {
    Err(std::io::Error::other(
        "Windows process inventory unavailable",
    ))
}

fn relevant_names(id: &str) -> &'static [&'static str] {
    match id {
        "apache" => &["httpd.exe"],
        "mariadb" => &["mysqld.exe", "mariadbd.exe"],
        "tomcat" => &[
            "java.exe",
            "javaw.exe",
            "tomcat8.exe",
            "tomcat9.exe",
            "tomcat10.exe",
            "tomcat11.exe",
        ],
        "mailpit" => &["mailpit.exe"],
        "mercury" => &["mercury.exe"],
        "filezilla" => &["filezilla server.exe"],
        _ => &[],
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ProcessFacts {
    pids: Vec<u32>,
    unreadable: bool,
}

/// All machine observations and effects used by the server action engine.
/// Implementations used by tests keep the machine entirely in memory.
trait ServerEnv {
    fn services(&self) -> Result<Vec<crate::discover::ServiceInfo>>;
    fn processes(&self) -> Result<Vec<Process>>;
    fn listeners(&self) -> Result<Vec<(u16, u32)>>;
    fn service_state(
        &self,
        name: &str,
    ) -> Result<(crate::component_service::ServiceState, u32, u32)>;
    fn identity(&self, pid: u32) -> Result<(PathBuf, u64)>;
    fn require_elevated(&self) -> Result<()>;
    fn apache_config_test(&self, exe: &Path, service: &str) -> Result<()>;
    fn ports_free(&self, ports: &[u16]) -> Result<()>;
    fn service_start(&self, name: &str) -> Result<()>;
    fn service_stop(&self, name: &str) -> Result<()>;
    fn health(&self, endpoint: &crate::production_endpoints::Endpoint) -> bool;
    fn pause(&self);
    fn mailpit(&self, root: &Path, work: &Path, action: &str) -> Result<String>;
    fn tomcat(&self, root: &Path, work: &Path, action: &str) -> Result<String>;
    fn tomcat_state(
        &self,
        root: &Path,
        work: &Path,
        listeners: &[(u16, u32)],
    ) -> Result<crate::modules_tomcat::State>;
    fn db_verify(&self, root: &Path, password: Option<&str>) -> Result<()>;
    fn db_shutdown(
        &self,
        root: &Path,
        endpoint: &crate::production_endpoints::Endpoint,
        password: Option<&str>,
    ) -> Result<()>;
    fn identity_alive(&self, pid: u32, exe: &Path, created: u64) -> Result<bool>;
}

struct LiveServerEnv;
impl ServerEnv for LiveServerEnv {
    fn services(&self) -> Result<Vec<crate::discover::ServiceInfo>> {
        Ok(crate::discover::list_services_via_scm()?)
    }
    fn processes(&self) -> Result<Vec<Process>> {
        Ok(processes()?)
    }
    fn listeners(&self) -> Result<Vec<(u16, u32)>> {
        listeners()
    }
    fn service_state(
        &self,
        name: &str,
    ) -> Result<(crate::component_service::ServiceState, u32, u32)> {
        let config = WindowsServices.query(name)?;
        let (state, pid) = crate::discover::service_state_and_pid(name)?;
        Ok((config, state, pid))
    }
    fn identity(&self, pid: u32) -> Result<(PathBuf, u64)> {
        Ok(crate::owned_process::process_identity(pid)?)
    }
    fn require_elevated(&self) -> Result<()> {
        crate::elevation::require_elevated("Changing a Windows service")
    }
    fn apache_config_test(&self, exe: &Path, service: &str) -> Result<()> {
        let output = crate::platform::output_with_timeout(
            crate::platform::command(exe).args(["-n", service, "-t"]),
            crate::platform::PROBE_TIMEOUT,
        )?;
        if output.status.success() {
            Ok(())
        } else {
            Err(MigrateError::GateBlocked(format!(
                "Apache configuration test failed: {}",
                crate::diagnostics::sanitize(&String::from_utf8_lossy(&output.stderr))
                    .chars()
                    .take(2048)
                    .collect::<String>()
            )))
        }
    }
    fn ports_free(&self, ports: &[u16]) -> Result<()> {
        crate::ports::assert_ports_free(ports).map_err(MigrateError::GateBlocked)
    }
    fn service_start(&self, name: &str) -> Result<()> {
        WindowsServices.start(name)
    }
    fn service_stop(&self, name: &str) -> Result<()> {
        WindowsServices.stop(name)
    }
    fn health(&self, ep: &crate::production_endpoints::Endpoint) -> bool {
        let host = if ep.host.is_unspecified() {
            if ep.host.is_ipv6() {
                std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
            } else {
                std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
            }
        } else {
            ep.host
        };
        std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::new(host, ep.port),
            std::time::Duration::from_millis(300),
        )
        .is_ok()
    }
    fn pause(&self) {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    fn mailpit(&self, root: &Path, work: &Path, action: &str) -> Result<String> {
        mailpit_action(root, work, action)
    }
    fn tomcat(&self, root: &Path, work: &Path, action: &str) -> Result<String> {
        match action {
            "start" => crate::modules_tomcat::start(root, work),
            "stop" => crate::modules_tomcat::stop(root, work),
            "restart" => crate::modules_tomcat::restart(root, work),
            _ => Err(MigrateError::GateBlocked("Unknown server action.".into())),
        }
    }
    fn tomcat_state(
        &self,
        root: &Path,
        work: &Path,
        listeners: &[(u16, u32)],
    ) -> Result<crate::modules_tomcat::State> {
        crate::modules_tomcat::inspect(root, work, listeners)
    }
    fn db_verify(&self, root: &Path, password: Option<&str>) -> Result<()> {
        let target = crate::cutover_wizard::repair_target_status(root, password);
        if target.status == "verified" {
            Ok(())
        } else {
            Err(MigrateError::GateBlocked(format!(
                "Cannot verify MariaDB's data folder: {}",
                target.detail
            )))
        }
    }
    fn db_shutdown(
        &self,
        root: &Path,
        endpoint: &crate::production_endpoints::Endpoint,
        password: Option<&str>,
    ) -> Result<()> {
        let bin = root.join("mysql/bin");
        let admin = if bin.join("mysqladmin.exe").is_file() {
            bin.join("mysqladmin.exe")
        } else {
            bin.join("mariadb-admin.exe")
        };
        let mut command = crate::platform::command(admin);
        let _defaults =
            crate::production_endpoints::configure_client_for(&mut command, endpoint, password)?;
        command.arg("shutdown");
        let output =
            crate::platform::output_with_timeout(&mut command, std::time::Duration::from_secs(30))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(MigrateError::GateBlocked(format!(
                "MariaDB refused clean shutdown: {}",
                crate::diagnostics::sanitize(&String::from_utf8_lossy(&output.stderr))
                    .chars()
                    .take(2048)
                    .collect::<String>()
            )))
        }
    }
    fn identity_alive(&self, pid: u32, exe: &Path, created: u64) -> Result<bool> {
        match crate::owned_process::process_identity(pid) {
            Ok((path, time)) => Ok(time == created
                && crate::module_process::identity_key(&path)
                    == crate::module_process::identity_key(exe)),
            Err(e) if e.raw_os_error() == Some(87) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}

fn process_facts(id: &str, allowed: &[String], inventory: &[Process]) -> ProcessFacts {
    let mut pids: Vec<_> = inventory
        .iter()
        .filter(|p| {
            p.path
                .as_ref()
                .is_some_and(|path| allowed.contains(&crate::module_process::identity_key(path)))
        })
        .map(|p| p.pid)
        .collect();
    pids.sort_unstable();
    let unreadable = inventory.iter().any(|p| {
        p.path.is_none()
            && relevant_names(id)
                .iter()
                .any(|name| p.name.eq_ignore_ascii_case(name))
    });
    ProcessFacts { pids, unreadable }
}

pub(crate) fn power_state(
    root: &Path,
    work: &Path,
    id: &str,
) -> Result<Option<crate::component_power::PowerState>> {
    use crate::component_power::PowerState;
    let record = if id == "mailpit" {
        crate::mailpit_update::power::load_record(work)?.map(|r| (r.xampp_root, r.state))
    } else if ["tomcat", "mercury", "filezilla"].contains(&id) {
        crate::component_power::load_journal(work, id)?.map(|r| (r.xampp_root, r.state))
    } else {
        None
    };
    match record {
        Some((owner, state))
            if matches!(state, PowerState::TurningOff | PowerState::TurningOn)
                || crate::safety_io::normalized(&owner)? == crate::safety_io::normalized(root)? =>
        {
            Ok(Some(state))
        }
        _ => Ok(None),
    }
}

#[derive(Clone, Copy)]
pub struct Module {
    pub id: &'static str,
    pub name: &'static str,
    pub executable: &'static str,
}

pub const MODULES: [Module; 6] = [
    Module {
        id: "apache",
        name: "Apache",
        executable: "apache/bin/httpd.exe",
    },
    Module {
        id: "mariadb",
        name: "MariaDB",
        executable: "mysql/bin/mysqld.exe",
    },
    Module {
        id: "tomcat",
        name: "Tomcat",
        executable: "tomcat/bin/tomcat9.exe",
    },
    Module {
        id: "mailpit",
        name: "Mailpit",
        executable: "mailpit/mailpit.exe",
    },
    Module {
        id: "mercury",
        name: "Mercury",
        executable: "MercuryMail/mercury.exe",
    },
    Module {
        id: "filezilla",
        name: "FileZilla",
        executable: "FileZillaFTP/FileZilla server.exe",
    },
];
pub const START_ORDER: [&str; 4] = ["mariadb", "apache", "tomcat", "mailpit"];
pub const STOP_ORDER: [&str; 4] = ["mailpit", "tomcat", "apache", "mariadb"];

#[derive(Debug, Clone, Serialize)]
pub struct Port {
    pub port: u16,
    pub holder: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub status: String,
    pub how: String,
    pub pids: Vec<u32>,
    pub ports: Vec<Port>,
    pub can_start: bool,
    pub can_stop: bool,
    pub can_restart: bool,
    pub needs_admin: bool,
    pub needs_admin_start: bool,
    pub needs_admin_stop: bool,
    pub needs_admin_restart: bool,
    pub stop_needs_password: bool,
    pub reason: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Capabilities {
    start: bool,
    stop: bool,
    restart: bool,
    admin_start: bool,
    admin_stop: bool,
    admin_restart: bool,
    stop_password: bool,
}

#[allow(dead_code)]
fn capabilities(
    id: &str,
    status: &str,
    service: bool,
    launch_blocked: bool,
    task: bool,
) -> Capabilities {
    let legacy = ["mercury", "filezilla"].contains(&id);
    let running = status == "Running";
    let stopped = status == "Stopped";
    let start_supported = service || id == "mailpit";
    let stop_supported = service || id == "mailpit" || id == "mariadb";
    let start = !legacy && !launch_blocked && stopped && start_supported;
    let stop = !legacy && running && stop_supported;
    let restart = !legacy && !launch_blocked && running && service;
    Capabilities {
        start,
        stop,
        restart,
        admin_start: service || task,
        admin_stop: service || task,
        admin_restart: service || task,
        stop_password: id == "mariadb" && !service && stop,
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub kept_php_versions: Option<usize>,
    pub root: PathBuf,
    pub elevated: bool,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActionOutcome {
    pub id: String,
    pub action: String,
    pub success: bool,
    pub message: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct ActionReport {
    pub outcomes: Vec<ActionOutcome>,
}

fn run_batch_with(
    ids: &[&str],
    action: &str,
    mut cancelled: impl FnMut() -> bool,
    mut run: impl FnMut(&str, &str) -> Result<String>,
) -> ActionReport {
    let mut outcomes = Vec::new();
    for &id in ids {
        if cancelled() {
            outcomes.push(ActionOutcome {
                id: id.into(),
                action: action.into(),
                success: false,
                message: "Cancelled before this server was changed.".into(),
            });
            break;
        }
        match run(id, action) {
            Ok(message) => outcomes.push(ActionOutcome {
                id: id.into(),
                action: action.into(),
                success: true,
                message,
            }),
            Err(MigrateError::Cancelled) => {
                outcomes.push(ActionOutcome {
                    id: id.into(),
                    action: action.into(),
                    success: false,
                    message: "Cancelled before this server was changed.".into(),
                });
                break;
            }
            Err(error) => outcomes.push(ActionOutcome {
                id: id.into(),
                action: action.into(),
                success: false,
                message: error.to_string(),
            }),
        }
    }
    ActionReport { outcomes }
}

/// Facts and effects for the service action, separated so the ordering and
/// refusals can be exercised without touching the machine's services.
trait ServiceAction {
    fn preflight(&self, start: bool) -> Result<()>;
    fn start(&self) -> Result<()>;
    fn stop(&self) -> Result<()>;
}

fn perform_service(action: &str, service: &dyn ServiceAction) -> Result<()> {
    match action {
        "start" => {
            service.preflight(true)?;
            crate::jobs::check_cancelled()?;
            crate::jobs::uncancellable(|| service.start())
        }
        "stop" => {
            service.preflight(false)?;
            crate::jobs::check_cancelled()?;
            crate::jobs::uncancellable(|| service.stop())
        }
        "restart" => {
            // Validate the new start before disturbing the running service.
            service.preflight(true)?;
            service.preflight(false)?;
            crate::jobs::check_cancelled()?;
            crate::jobs::uncancellable(|| {
                service.stop()?;
                service.start()
            })
        }
        _ => Err(MigrateError::GateBlocked("Unknown server action".into())),
    }
}

struct LiveServiceAction<'a> {
    root: &'a Path,
    module: Module,
    service: &'a crate::discover::ServiceInfo,
    env: &'a dyn ServerEnv,
}
fn service_processes(
    env: &dyn ServerEnv,
    service: &crate::discover::ServiceInfo,
    pid: u32,
    id: &str,
) -> Result<Vec<u32>> {
    if pid == 0 {
        return Err(MigrateError::GateBlocked(
            "The service has no identifiable process.".into(),
        ));
    }
    let expected = crate::services::service_executable_lenient(&service.image_path)
        .ok_or_else(|| MigrateError::GateBlocked("The service executable is unclear.".into()))?;
    let (parent_exe, parent_created) = env.identity(pid).map_err(|e| {
        MigrateError::GateBlocked(format!("Cannot identify the service process: {e}"))
    })?;
    if crate::module_process::identity_key(&parent_exe)
        != crate::module_process::identity_key(&expected)
    {
        return Err(MigrateError::GateBlocked(
            "The service process does not match its configured executable.".into(),
        ));
    }
    let mut result = vec![pid];
    if id == "apache" {
        for child in env
            .processes()?
            .iter()
            .filter(|p| p.parent_pid == pid && p.name.eq_ignore_ascii_case("httpd.exe"))
        {
            let (path, created) = env.identity(child.pid).map_err(|e| {
                MigrateError::GateBlocked(format!(
                    "Cannot identify Apache worker PID {}: {e}",
                    child.pid
                ))
            })?;
            if created >= parent_created
                && crate::module_process::identity_key(&path)
                    == crate::module_process::identity_key(&expected)
            {
                result.push(child.pid);
            }
        }
    }
    Ok(result)
}
fn configured_ports(root: &Path, id: &str) -> Vec<u16> {
    match id {
        "apache" => crate::production_endpoints::parse_apache_listen_endpoints(root)
            .iter()
            .map(|p| p.port)
            .collect(),
        "mariadb" => vec![crate::production_endpoints::parse_mariadb_endpoint(root).port],
        "tomcat" => crate::tomcat_update::watch::read_ports(&root.join("tomcat"))
            .map(|p| {
                p.http
                    .into_iter()
                    .chain(p.ajp)
                    .chain(p.shutdown.map(|(port, _)| port))
                    .collect()
            })
            .unwrap_or_default(),
        _ => vec![],
    }
}

fn mailpit_action(root: &Path, work: &Path, action: &str) -> Result<String> {
    use crate::mailpit_update::env::LiveEnv;
    let env = LiveEnv::new(work);
    mailpit_action_with(&env, root, work, action, &listeners)
}

fn mailpit_action_with(
    env: &dyn crate::mailpit_update::env::Env,
    root: &Path,
    work: &Path,
    action: &str,
    listener_snapshot: &dyn Fn() -> Result<Vec<(u16, u32)>>,
) -> Result<String> {
    use crate::mailpit_update::{control, layout, task};
    let json = layout::load_json(root)?
        .ok_or_else(|| MigrateError::GateBlocked("Mailpit is not set up.".into()))?;
    crate::mailpit_update::ensure_no_open_change(work)?;
    let mut task_enabled = false;
    if let Some(name) = &json.task_name {
        let info = env.tasks().query(name)?.ok_or_else(|| {
            MigrateError::GateBlocked(
                "The recorded Mailpit task is missing; repair it from the Mailpit page.".into(),
            )
        })?;
        if !task::is_ours(&info, root) {
            return Err(MigrateError::GateBlocked(
                "The recorded Mailpit task does not belong to this installation.".into(),
            ));
        }
        task_enabled = info.enabled;
        if !info.enabled && action != "stop" {
            return Err(MigrateError::GateBlocked("The recorded Mailpit task is disabled. Turn it back on on the Mailpit page before starting it.".into()));
        }
    }
    let running = env.processes().find_mailpit_for_copy(&layout::exe(root))?;
    let pids: Vec<u32> = running.iter().map(|p| p.pid).collect();
    let ports = [json.smtp_port, json.http_port];
    if action == "restart" {
        if task_enabled {
            env.require_elevated("Restarting Mailpit through its scheduled task")?;
        }
        let current = listener_snapshot()?;
        if ports.iter().any(|port| {
            current
                .iter()
                .any(|(p, pid)| p == port && !pids.contains(pid))
        }) {
            return Err(MigrateError::GateBlocked(
                "One of Mailpit's ports belongs to another program.".into(),
            ));
        }
    }
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress(
        "Changing Mailpit. Once the change begins it will finish before cancelling.",
    );
    crate::jobs::uncancellable(|| {
        if action == "stop" || action == "restart" {
            control::stop_with(env, Some(root), work)?;
        }
        if action == "start" || action == "restart" {
            if task_enabled && (action == "restart" || pids.is_empty()) {
                let name = json.task_name.as_ref().ok_or_else(|| {
                    MigrateError::GateBlocked("Mailpit's task name is missing.".into())
                })?;
                match env.tasks().query(name)? {
                    Some(info) if info.enabled && task::is_ours(&info, root) => {}
                    _ => {
                        return Err(MigrateError::GateBlocked(
                            "Mailpit's task changed or was disabled; it was not started.".into(),
                        ))
                    }
                }
                env.require_elevated("Starting Mailpit through its scheduled task")?;
                for port in ports {
                    if let Some(holder) =
                        crate::mailpit_update::check::holder_words(&env.probe().holder(port))
                    {
                        return Err(MigrateError::GateBlocked(format!(
                            "Mailpit cannot start: port {port} is held by {holder}."
                        )));
                    }
                }
                env.tasks().run(name)?;
                control::wait_until_answering(env, root, &json)?;
            } else {
                control::start_with(env, Some(root), work)?;
            }
            let found = env.processes().find_mailpit_for_copy(&layout::exe(root))?;
            let pids: Vec<_> = found.iter().map(|p| p.pid).collect();
            let current = listener_snapshot()?;
            if pids.len() != 1
                || ports.iter().any(|port| {
                    !current.iter().any(|(p, pid)| p == port && *pid == pids[0])
                        || current.iter().any(|(p, pid)| p == port && *pid != pids[0])
                })
            {
                return Err(MigrateError::GateBlocked(
                    "Mailpit started, but ownership of its listening ports could not be verified."
                        .into(),
                ));
            }
        }
        Ok(format!("Mailpit {action} completed."))
    })
}

fn stop_standalone_mariadb(
    env: &dyn ServerEnv,
    root: &Path,
    password: Option<&str>,
) -> Result<String> {
    let confidence = crate::production_endpoints::endpoint_confidence(root);
    if !confidence.mariadb_config_found || confidence.mariadb_needs_manual_review {
        return Err(MigrateError::GateBlocked(
            "MariaDB's configuration needs review before its shutdown target can be identified."
                .into(),
        ));
    }
    let endpoint = crate::production_endpoints::parse_mariadb_endpoint(root);
    if !endpoint.host.is_loopback() && !endpoint.host.is_unspecified() {
        return Err(MigrateError::GateBlocked(
            "MariaDB's configured endpoint is not local; no credentials were sent.".into(),
        ));
    }
    let bin = root.join("mysql/bin");
    let allowed =
        ["mysqld.exe", "mariadbd.exe"].map(|n| crate::module_process::identity_key(&bin.join(n)));
    if !env
        .listeners()?
        .iter()
        .any(|(port, _)| *port == endpoint.port)
    {
        let facts = process_facts("mariadb", &allowed, &env.processes()?);
        if !facts.unreadable && facts.pids.is_empty() {
            return Ok("MariaDB is already stopped.".into());
        }
        return Err(MigrateError::GateBlocked(
            "A MariaDB process may still be running, but its configured port is not listening."
                .into(),
        ));
    }
    let owner = || -> Result<u32> {
        let mut pids: Vec<_> = env
            .listeners()?
            .into_iter()
            .filter_map(|(port, pid)| (port == endpoint.port).then_some(pid))
            .collect();
        pids.sort_unstable();
        pids.dedup();
        if pids.len() != 1 {
            return Err(MigrateError::GateBlocked(
                "MariaDB's listening process is missing or ambiguous.".into(),
            ));
        }
        Ok(pids[0])
    };
    let pid = owner()?;
    let (exe, created) = env.identity(pid).map_err(|e| {
        MigrateError::GateBlocked(format!("Cannot identify MariaDB's listener: {e}"))
    })?;
    if !allowed.contains(&crate::module_process::identity_key(&exe)) {
        return Err(MigrateError::GateBlocked(
            "The database port belongs to another program; no credentials were sent.".into(),
        ));
    }
    env.db_verify(root, password)?;
    let same = || {
        owner().is_ok_and(|p| p == pid)
            && env.identity(pid).is_ok_and(|(p, t)| {
                crate::module_process::identity_key(&p) == crate::module_process::identity_key(&exe)
                    && t == created
            })
    };
    if !same() {
        return Err(MigrateError::GateBlocked(
            "MariaDB's listener changed during verification; nothing was sent.".into(),
        ));
    }
    crate::jobs::check_cancelled()?;
    crate::jobs::uncancellable(|| {
        if !same() {
            return Err(MigrateError::GateBlocked(
                "MariaDB's listener changed before shutdown; nothing was sent.".into(),
            ));
        }
        env.db_shutdown(root, &endpoint, password)?;
        for _ in 0..60 {
            if !env.identity_alive(pid, &exe, created)? {
                return Ok("MariaDB stopped cleanly.".into());
            }
            env.pause();
        }
        Err(MigrateError::GateBlocked(
            "MariaDB has not exited after clean shutdown was requested.".into(),
        ))
    })
}
impl ServiceAction for LiveServiceAction<'_> {
    fn preflight(&self, start: bool) -> Result<()> {
        self.env.require_elevated()?;
        let (state, raw, service_pid) = self.env.service_state(&self.service.name)?;
        let exe = executable(self.module, self.root);
        let allowed: Vec<_> = relevant_names(self.module.id)
            .iter()
            .filter(|n| !n.eq_ignore_ascii_case("java.exe") && !n.eq_ignore_ascii_case("javaw.exe"))
            .map(|n| {
                crate::module_process::identity_key(&exe.parent().unwrap_or(self.root).join(n))
            })
            .collect();
        if !crate::services::service_executable_lenient(&state.image_path)
            .is_some_and(|p| allowed.contains(&crate::module_process::identity_key(&p)))
        {
            return Err(MigrateError::GateBlocked(
                "The service no longer points to this installation's server executable.".into(),
            ));
        }
        if ![1, 4].contains(&raw) {
            return Err(MigrateError::GateBlocked(
                "The service is changing state or its state is unknown; refresh and try again."
                    .into(),
            ));
        }
        if !start && raw == 4 {
            service_processes(self.env, self.service, service_pid, self.module.id)?;
        }
        if start && state.start_type == crate::component_service::StartType::Disabled {
            return Err(MigrateError::GateBlocked(
                "The service is disabled. Turn it back on first.".into(),
            ));
        }
        if start {
            let listeners = self.env.listeners()?;
            if configured_ports(self.root, self.module.id).is_empty() {
                return Err(MigrateError::GateBlocked(
                    "The server's configured ports could not be determined.".into(),
                ));
            }
            let owned = if raw == 4 {
                service_processes(self.env, self.service, service_pid, self.module.id)?
            } else {
                Vec::new()
            };
            for port in configured_ports(self.root, self.module.id) {
                if listeners
                    .iter()
                    .any(|(p, pid)| *p == port && !owned.contains(pid))
                {
                    return Err(MigrateError::GateBlocked(format!(
                        "Port {port} is held by a program that cannot be verified as this service."
                    )));
                }
            }
        }
        if start && self.module.id == "apache" {
            self.env.apache_config_test(&exe, &self.service.name)?;
        }
        Ok(())
    }
    fn start(&self) -> Result<()> {
        self.preflight(true)?;
        let (_, state, _) = self.env.service_state(&self.service.name)?;
        if state != 1 {
            return Err(MigrateError::GateBlocked(
                "The service is no longer stopped.".into(),
            ));
        }
        self.env
            .ports_free(&configured_ports(self.root, self.module.id))?;
        self.env.service_start(&self.service.name)?;
        let (_, state, pid) = self.env.service_state(&self.service.name)?;
        if state != 4 || pid == 0 {
            return Err(MigrateError::GateBlocked(
                "The service did not reach Running.".into(),
            ));
        }
        let ports = configured_ports(self.root, self.module.id);
        if !ports.is_empty() {
            for attempt in 0..=60 {
                let owned = service_processes(self.env, self.service, pid, self.module.id)?;
                let current = self.env.listeners()?;
                if ports.iter().all(|port| {
                    current
                        .iter()
                        .any(|(p, owner)| p == port && owned.contains(owner))
                        && current
                            .iter()
                            .filter(|(p, _)| p == port)
                            .all(|(_, owner)| owned.contains(owner))
                }) {
                    let health_endpoint = match self.module.id {
                        "apache" => {
                            crate::production_endpoints::parse_apache_listen_endpoints(self.root)
                                .into_iter()
                                .next()
                        }
                        "mariadb" => Some(crate::production_endpoints::parse_mariadb_endpoint(
                            self.root,
                        )),
                        "tomcat" => {
                            crate::tomcat_update::watch::read_ports(&self.root.join("tomcat"))
                                .and_then(|p| p.http.first().copied())
                                .map(crate::production_endpoints::Endpoint::loopback)
                        }
                        _ => None,
                    };
                    if health_endpoint.is_none_or(|ep| self.env.health(&ep)) {
                        break;
                    }
                }
                if attempt == 60 {
                    return Err(MigrateError::GateBlocked("The service started, but its configured ports could not be verified as owned by it.".into()));
                }
                self.env.pause();
            }
        }
        Ok(())
    }
    fn stop(&self) -> Result<()> {
        self.preflight(false)?;
        let (_, state, _) = self.env.service_state(&self.service.name)?;
        if state != 4 {
            return Err(MigrateError::GateBlocked(
                "The service is no longer running.".into(),
            ));
        }
        self.env.service_stop(&self.service.name)
    }
}

fn run_one_with(
    env: &dyn ServerEnv,
    root: &Path,
    work: &Path,
    id: &str,
    action: &str,
    password: Option<&str>,
) -> Result<String> {
    let module = MODULES
        .iter()
        .copied()
        .find(|m| m.id == id)
        .ok_or_else(|| MigrateError::GateBlocked(format!("Unknown server {id:?}")))?;
    if ["mercury", "filezilla"].contains(&id) {
        return Err(MigrateError::GateBlocked("Use Turn off or Turn back on from the component page; starting this legacy server is available in the XAMPP Control Panel.".into()));
    }
    crate::safety_io::separate(root, work)?;
    crate::safety_io::require_supported_paths(root, work)?;
    let _install = crate::safety_io::operation_lock(root)?;
    let _work =
        crate::work_root_guard::assert_independent_work_root_access(work, "change a server")?;
    crate::install_registry::ensure_no_other_open_work(
        root,
        work,
        crate::install_registry::Scope::Upgrade,
    )?;
    if action != "stop" && ["tomcat", "mailpit"].contains(&id) {
        crate::install_registry::ensure_no_other_off_server(root, work, id)?;
    }
    crate::component_swap::ensure_no_component_update_open(work)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(work, "changing a server")?;
    if ["tomcat", "mailpit"].contains(&id) {
        let state = power_state(root, work, id)?;
        if state.is_some_and(|s| {
            s != crate::component_power::PowerState::On
                && !(s == crate::component_power::PowerState::Off && action == "stop")
        }) {
            return Err(MigrateError::GateBlocked("The server is turned off or its Turn off operation is incomplete; open its component page first.".into()));
        }
    }
    if id == "mailpit" {
        return env.mailpit(root, work, action);
    }
    let exe = executable(module, root);
    let keys: Vec<_> = relevant_names(id)
        .iter()
        .filter(|n| !n.eq_ignore_ascii_case("java.exe") && !n.eq_ignore_ascii_case("javaw.exe"))
        .map(|n| crate::module_process::identity_key(&exe.parent().unwrap_or(root).join(n)))
        .collect();
    let all = env.services()?;
    let matches: Vec<_> = all
        .iter()
        .filter(|s| {
            crate::services::service_executable_lenient(&s.image_path)
                .is_some_and(|p| keys.contains(&crate::module_process::identity_key(&p)))
        })
        .collect();
    if id == "tomcat" && matches.is_empty() {
        if action == "stop" {
            let state = env.tomcat_state(root, work, &env.listeners()?)?;
            if state.status == "Stopped" {
                return Ok("Tomcat is already stopped.".into());
            }
            if state.status == "Unknown" {
                return Err(MigrateError::GateBlocked(
                    state
                        .reason
                        .unwrap_or_else(|| "Tomcat's state could not be verified.".into()),
                ));
            }
        }
        return env.tomcat(root, work, action);
    }
    if id == "tomcat"
        && matches.len() == 1
        && action != "start"
        && env
            .service_state(&matches[0].name)
            .is_ok_and(|(_, state, _)| state == 1)
    {
        let info = env.tomcat_state(root, work, &env.listeners()?)?;
        if info.status == "Running" {
            return env.tomcat(root, work, action);
        }
        if info.status == "Unknown" {
            return Err(MigrateError::GateBlocked(
                info.reason
                    .unwrap_or_else(|| "Tomcat's state could not be verified.".into()),
            ));
        }
    }
    if id == "mariadb"
        && action == "stop"
        && (matches.is_empty()
            || (matches.len() == 1
                && env
                    .service_state(&matches[0].name)
                    .is_ok_and(|(_, state, _)| state == 1)))
    {
        return stop_standalone_mariadb(env, root, password);
    }
    if matches.len() != 1 {
        return Err(MigrateError::GateBlocked(
            if matches.is_empty() {
                "No matching Windows service is registered for this server."
            } else {
                "More than one matching service is registered; resolve the ambiguity first."
            }
            .into(),
        ));
    }
    let service = matches[0];
    let inv = env.processes()?;
    let facts = process_facts(id, &keys, &inv);
    if facts.unreadable {
        return Err(MigrateError::GateBlocked(
            "A relevant process has an unreadable path; its identity cannot be checked.".into(),
        ));
    }
    let (_, actual, _) = env.service_state(&service.name)?;
    if actual == 1 && !facts.pids.is_empty() {
        return Err(MigrateError::GateBlocked("The service is stopped but a server process is running outside it. Stop it in the XAMPP Control Panel.".into()));
    }
    match (action, actual) {
        ("start", 4) => return Ok("Already running.".into()),
        ("stop", 1) => return Ok("Already stopped.".into()),
        ("start", 1) | ("stop", 4) | ("restart", 4) => {}
        ("restart", 1) => {
            return Err(MigrateError::GateBlocked(
                "The server is stopped; use Start.".into(),
            ))
        }
        ("start" | "stop" | "restart", _) => {
            return Err(MigrateError::GateBlocked(
                "The service is changing state or its state is unknown.".into(),
            ))
        }
        _ => return Err(MigrateError::GateBlocked("Unknown server action.".into())),
    }
    if action == "start" {
        let ports: Vec<u16> = match id {
            "apache" => crate::production_endpoints::parse_apache_listen_endpoints(root)
                .iter()
                .map(|p| p.port)
                .collect(),
            "mariadb" => vec![crate::production_endpoints::parse_mariadb_endpoint(root).port],
            "tomcat" => crate::tomcat_update::watch::read_ports(&root.join("tomcat"))
                .map(|p| p.http.into_iter().chain(p.ajp).collect())
                .unwrap_or_default(),
            _ => vec![],
        };
        env.ports_free(&ports)?;
    }
    crate::jobs::report_progress(&format!(
        "Changing {}. Once the service change begins it will finish before cancelling.",
        module.name
    ));
    perform_service(
        action,
        &LiveServiceAction {
            root,
            module,
            service,
            env,
        },
    )?;
    Ok(format!("{} {} completed.", module.name, action))
}

fn batch_supported(env: &dyn ServerEnv, root: &Path, id: &str, action: &str) -> Result<bool> {
    let Some(module) = MODULES.iter().copied().find(|m| m.id == id) else {
        return Ok(false);
    };
    let exists = match id {
        "apache" => root.join("apache/bin/httpd.exe").is_file(),
        "mariadb" => {
            root.join("mysql/bin/mysqld.exe").is_file()
                || root.join("mysql/bin/mariadbd.exe").is_file()
        }
        "tomcat" => root.join("tomcat").is_dir(),
        "mailpit" => crate::mailpit_update::layout::load_json(root)?.is_some(),
        _ => false,
    };
    if !exists {
        return Ok(false);
    }
    if id == "apache" || (id == "mariadb" && action == "start") {
        let exe = executable(module, root);
        let keys: Vec<_> = relevant_names(id)
            .iter()
            .map(|n| crate::module_process::identity_key(&exe.parent().unwrap_or(root).join(n)))
            .collect();
        return Ok(env.services()?.iter().any(|service| {
            crate::services::service_executable_lenient(&service.image_path)
                .is_some_and(|path| keys.contains(&crate::module_process::identity_key(&path)))
        }));
    }
    Ok(true)
}

pub fn action(
    root: &Path,
    work: &Path,
    id: &str,
    action: &str,
    password: Option<&str>,
) -> Result<ActionReport> {
    if let Some(password) = password {
        crate::diagnostics::register_secrets(&[password.to_owned()]);
    }
    let root = crate::mariadb_update::resolve_root(Some(root))?;
    action_with(&LiveServerEnv, &root, work, id, action, password)
}

fn action_with(
    env: &dyn ServerEnv,
    root: &Path,
    work: &Path,
    id: &str,
    action: &str,
    password: Option<&str>,
) -> Result<ActionReport> {
    let batch = id == "all";
    if !["start", "stop", "restart"].contains(&action) {
        return Err(MigrateError::GateBlocked("Unknown server action.".into()));
    }
    let ids: Vec<&str> = if id == "all" {
        match action {
            "start" => START_ORDER.to_vec(),
            "stop" => STOP_ORDER.to_vec(),
            _ => {
                return Err(MigrateError::GateBlocked(
                    "Restart all is not supported.".into(),
                ))
            }
        }
    } else {
        vec![id]
    };
    Ok(run_batch_with(
        &ids,
        action,
        crate::jobs::cancel_requested,
        |id, action| {
            if batch && !batch_supported(env, root, id, action)? {
                return Ok("Skipped: not installed or this action is unsupported.".into());
            }
            run_one_with(env, root, work, id, action, password).map_err(|e| {
                if id == "mailpit" {
                    return crate::failure_logs::append_paths_error(
                        e,
                        &[crate::mailpit_update::layout::log_path(root)],
                    );
                }
                let servers: &[crate::failure_logs::Server] = match id {
                    "apache" => &[crate::failure_logs::Server::Apache],
                    "mariadb" => &[crate::failure_logs::Server::MariaDb],
                    "tomcat" => &[crate::failure_logs::Server::Tomcat],
                    _ => &[],
                };
                crate::failure_logs::append_error(e, root, servers)
            })
        },
    ))
}

/// One bounded listener query for the entire refresh, not a child per port.
fn listeners() -> Result<Vec<(u16, u32)>> {
    crate::modules_tcp::listeners()
        .map_err(|e| MigrateError::Other(format!("Windows could not list listening ports: {e}")))
}

fn holder(
    port: u16,
    listeners: &Result<Vec<(u16, u32)>>,
    processes: &std::io::Result<Vec<Process>>,
) -> Option<String> {
    let (Ok(list), Ok(processes)) = (listeners, processes) else {
        return Some("The port owner could not be read".into());
    };
    let mut pids: Vec<_> = list
        .iter()
        .filter_map(|(p, pid)| (*p == port).then_some(*pid))
        .collect();
    pids.sort_unstable();
    pids.dedup();
    if pids.is_empty() {
        return None;
    }
    Some(
        pids.into_iter()
            .map(|pid| {
                let name = processes
                    .iter()
                    .find(|p| p.pid == pid)
                    .map(|p| p.name.as_str())
                    .unwrap_or("unknown program");
                format!("PID {pid} ({name})")
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

fn executable(module: Module, root: &Path) -> PathBuf {
    if module.id == "tomcat" {
        // The service executable changes with the installed Tomcat line.
        let bin = root.join("tomcat/bin");
        for name in ["tomcat11.exe", "tomcat10.exe", "tomcat9.exe", "tomcat8.exe"] {
            if bin.join(name).is_file() {
                return bin.join(name);
            }
        }
    }
    root.join(module.executable)
}

/// Build a snapshot from one inventory. Errors remain unknown rather than
/// turning an unreadable process or service inventory into "Stopped".
pub fn snapshot(root: &Path, work: &Path) -> Result<Snapshot> {
    if !root.is_dir() {
        return Err(MigrateError::InstallNotFound(root.display().to_string()));
    }
    let services = crate::discover::list_services_via_scm();
    let processes = processes();
    let listeners = listeners();
    let manager = WindowsServices;
    let mailpit = crate::mailpit_update::layout::load_json(root);
    let mut rows = Vec::new();
    for module in MODULES {
        let exe = executable(module, root);
        let present = match module.id {
            "tomcat" => root.join("tomcat").is_dir(),
            "mercury" => root.join("MercuryMail").is_dir(),
            "filezilla" => root.join("FileZillaFTP").is_dir(),
            "mailpit" => root.join("mailpit").is_dir(),
            "mariadb" => exe.is_file() || root.join("mysql/bin/mariadbd.exe").is_file(),
            _ => exe.is_file(),
        };
        if !present {
            continue;
        }
        let keys: Vec<_> = relevant_names(module.id)
            .iter()
            .filter(|n| !n.eq_ignore_ascii_case("java.exe") && !n.eq_ignore_ascii_case("javaw.exe"))
            .map(|n| exe.parent().unwrap_or(root).join(n))
            .map(|p| crate::module_process::identity_key(&p))
            .collect();
        let matched_services: Vec<_> = services
            .as_ref()
            .ok()
            .into_iter()
            .flatten()
            .filter(|s| {
                crate::services::service_executable_lenient(&s.image_path)
                    .is_some_and(|p| keys.contains(&crate::module_process::identity_key(&p)))
            })
            .collect();
        let facts = processes
            .as_ref()
            .ok()
            .map(|ps| process_facts(module.id, &keys, ps));
        let mut pids = facts.as_ref().map(|f| f.pids.clone()).unwrap_or_default();
        let mut unreadable = facts.as_ref().is_some_and(|f| f.unreadable);
        // SCM can identify a protected service process from its matching
        // configured executable and exact PID, even if its image is hidden.
        if unreadable && matched_services.len() == 1 {
            if let (Ok(ps), Ok((4, service_pid))) = (
                &processes,
                crate::discover::service_state_and_pid(&matched_services[0].name),
            ) {
                if service_pid != 0 {
                    let hidden: Vec<_> = ps
                        .iter()
                        .filter(|p| {
                            p.path.is_none()
                                && relevant_names(module.id)
                                    .iter()
                                    .any(|name| p.name.eq_ignore_ascii_case(name))
                        })
                        .collect();
                    if hidden.iter().all(|p| p.pid == service_pid) {
                        unreadable = false;
                        if !pids.contains(&service_pid) {
                            pids.push(service_pid);
                            pids.sort_unstable();
                        }
                    }
                }
            }
        }
        let mut status = "Unknown".to_string();
        let mut how = "Unknown".to_string();
        let mut reason = None;
        let mut needs_admin = false;
        let mut launch_blocked = false;
        let mut task = false;
        let mut detached_tomcat = None;
        if services.is_err()
            || processes.is_err()
            || matched_services.len() > 1
            || unreadable
            || (module.id == "mailpit" && mailpit.is_err())
        {
            reason = Some(
                "Windows could not unambiguously identify the server's services and processes."
                    .into(),
            );
        } else if let Some(service) = matched_services.first() {
            needs_admin = true;
            match (
                manager.query(&service.name),
                crate::discover::service_current_state(&service.name),
            ) {
                (Ok(s), Ok(state)) => {
                    how = format!(
                        "Windows service {} ({})",
                        service.name,
                        s.start_type.label()
                    );
                    status = match state {
                        1 => "Stopped",
                        2 => "Starting",
                        3 => "Stopping",
                        4 => "Running",
                        _ => "Unknown",
                    }
                    .into();
                    if state == 1 && !pids.is_empty() {
                        status = "Running".into();
                        how = "Started outside a Windows service".into();
                        reason = Some("The registered service is stopped while a server process is running outside it.".into());
                    }
                    if s.start_type == crate::component_service::StartType::Disabled {
                        launch_blocked = true;
                        reason = Some("The Windows service is disabled.".into());
                    }
                }
                _ => reason = Some("The Windows service state could not be read.".into()),
            }
        } else if !pids.is_empty() {
            status = "Running".into();
            how = "Started outside a Windows service".into();
        } else if module.id == "tomcat" {
            reason = Some(
                "Tomcat's Java process cannot be identified by its executable path alone.".into(),
            );
        } else {
            status = "Stopped".into();
            how = "Not running".into();
        }
        if module.id == "tomcat"
            && !unreadable
            && services.is_ok()
            && processes.is_ok()
            && matched_services.len() <= 1
            && (status == "Stopped" || (matched_services.is_empty() && status == "Unknown"))
        {
            match &listeners {
                Ok(list) => match crate::modules_tomcat::inspect(root, work, list) {
                    Ok(info) => {
                        if matched_services.is_empty() || info.status != "Stopped" {
                            status = info.status.clone();
                            if let Some(pid) = info.pid {
                                if !pids.contains(&pid) {
                                    pids.push(pid);
                                }
                            }
                            how = match info.status.as_str() {
                                "Running" => "Started by XAMPP Toolbox".into(),
                                "Stopped" => "Not running".into(),
                                _ => "Unknown".into(),
                            };
                            reason = info.reason.clone();
                            detached_tomcat = Some(info);
                        }
                    }
                    Err(e) => {
                        status = "Unknown".into();
                        how = "Unknown".into();
                        reason = Some(format!("Tomcat's state could not be verified: {e}"));
                    }
                },
                Err(_) => {
                    status = "Unknown".into();
                    how = "Unknown".into();
                    reason = Some("Tomcat's listening ports could not be read.".into());
                }
            }
        }
        let power = power_state(root, work, module.id);
        match power {
            Ok(Some(crate::component_power::PowerState::Off)) => {
                launch_blocked = true;
                if status == "Running" {
                    reason = Some("This server is running even though it is turned off. Use Turn back on before starting it again.".into());
                } else if status == "Stopped" {
                    status = "Turned off".into();
                    reason = Some("Use Turn back on on the component page first.".into());
                } else {
                    reason = Some(
                        "The server is turned off, but its running state could not be verified."
                            .into(),
                    );
                }
            }
            Ok(Some(
                crate::component_power::PowerState::TurningOff
                | crate::component_power::PowerState::TurningOn,
            ))
            | Err(_) => {
                launch_blocked = true;
                status = "Unknown".into();
                reason =
                    Some("The Turn off operation needs attention on the component page.".into());
            }
            _ => {}
        }
        if module.id == "mailpit" {
            if let Some(name) = mailpit
                .as_ref()
                .ok()
                .and_then(|j| j.as_ref())
                .and_then(|j| j.task_name.as_ref())
            {
                use crate::mailpit_update::env::Env;
                let env = crate::mailpit_update::env::LiveEnv::new(work);
                match env.tasks().query(name) {
                    Ok(Some(info)) if crate::mailpit_update::task::is_ours(&info, root) => {
                        task = true;
                        needs_admin = true;
                        how = if status == "Running" {
                            "Scheduled task or detached Mailpit".into()
                        } else {
                            format!(
                                "Scheduled task {} ({})",
                                name,
                                if info.enabled { "enabled" } else { "disabled" }
                            )
                        };
                        if !info.enabled {
                            launch_blocked = true;
                            reason =
                                Some("The Mailpit task is disabled; turn it back on first.".into());
                        }
                    }
                    _ => {
                        status = "Unknown".into();
                        launch_blocked = true;
                        reason = Some("The recorded Mailpit task could not be verified.".into());
                    }
                }
            }
        }
        let ports: Vec<u16> = match module.id {
            "apache" => crate::production_endpoints::parse_apache_listen_endpoints(root)
                .into_iter()
                .map(|p| p.port)
                .collect(),
            "mariadb" => vec![crate::production_endpoints::parse_mariadb_endpoint(root).port],
            "tomcat" => detached_tomcat
                .as_ref()
                .map(|s| s.ports.clone())
                .unwrap_or_else(|| configured_ports(root, "tomcat")),
            "mailpit" => mailpit
                .as_ref()
                .ok()
                .and_then(|j| j.as_ref())
                .map(|j| vec![j.smtp_port, j.http_port])
                .unwrap_or_default(),
            "mercury" | "filezilla" => {
                let mut ports: Vec<_> = listeners
                    .as_ref()
                    .ok()
                    .into_iter()
                    .flatten()
                    .filter_map(|(port, pid)| pids.contains(pid).then_some(*port))
                    .collect();
                if module.id == "filezilla" {
                    let folder = root.join("FileZillaFTP");
                    if let Some(settings) = ["FileZilla Server.xml", "FileZillaServer.xml"]
                        .iter()
                        .map(|name| folder.join(name))
                        .find(|path| path.is_file())
                        .and_then(|path| crate::filezilla_update::settings09::read(&path).ok())
                    {
                        ports.extend(settings.ftp_ports);
                    }
                }
                ports.sort_unstable();
                ports.dedup();
                ports
            }
            _ => vec![],
        };
        let version = match module.id {
            "mailpit" => mailpit
                .as_ref()
                .ok()
                .and_then(|j| j.as_ref())
                .map(|j| j.version.clone()),
            "tomcat" => crate::extra_components::tomcat_version(&root.join("tomcat")),
            _ => crate::php_update::prepare::file_version(&exe)
                .map(|(a, b, c, _)| format!("{a}.{b}.{c}")),
        };
        let service_mode = matched_services.len() == 1 && how.starts_with("Windows service");
        let mut cap = capabilities(module.id, &status, service_mode, launch_blocked, task);
        if let Some(info) = &detached_tomcat {
            cap.start = info.can_start && !launch_blocked && status == "Stopped";
            cap.stop = info.can_stop && status == "Running";
            cap.restart = info.can_restart && !launch_blocked && status == "Running";
            cap.admin_start = false;
            cap.admin_stop = false;
            cap.admin_restart = false;
        }
        if module.id == "mailpit" && status == "Running" && !launch_blocked {
            cap.restart = true;
        }
        if module.id == "apache" && !service_mode && status == "Running" {
            reason = Some("Stop Apache in the XAMPP Control Panel.".into());
        }
        if ["apache", "mariadb"].contains(&module.id) && !service_mode && status == "Stopped" {
            reason = Some("Starting requires this installation's Windows service.".into());
        }
        if ["mercury", "filezilla"].contains(&module.id) && reason.is_none() {
            reason = Some(format!(
                "Start it in the XAMPP Control Panel. To turn it off for good, use Manage {}.",
                module.name
            ));
        }
        rows.push(Row {
            id: module.id.into(),
            name: module.name.into(),
            version,
            status,
            how,
            pids,
            ports: ports
                .into_iter()
                .map(|port| Port {
                    port,
                    holder: holder(port, &listeners, &processes),
                })
                .collect(),
            can_start: cap.start,
            can_stop: cap.stop,
            can_restart: cap.restart,
            needs_admin,
            needs_admin_start: cap.admin_start,
            needs_admin_stop: cap.admin_stop,
            needs_admin_restart: cap.admin_restart,
            stop_needs_password: cap.stop_password,
            reason,
        });
    }
    Ok(Snapshot {
        kept_php_versions: if root.join(crate::php_update::kept::DIRECTORY).exists() {
            std::fs::read_dir(root.join(crate::php_update::kept::DIRECTORY))
                .and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>())
                .ok()
                .map(|entries| entries.len())
        } else {
            Some(0)
        },
        root: root.to_path_buf(),
        elevated: crate::elevation::process_is_elevated(),
        rows,
    })
}
