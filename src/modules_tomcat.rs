//! Conservative parsing and identity checks for detached Tomcat control.
//! This module deliberately refuses ambiguous configuration and identity.
use crate::error::{MigrateError, Result};
use std::path::Path;

#[derive(Clone, PartialEq, Eq)]
struct Config {
    shutdown: Option<(u16, String)>,
    ports: Vec<u16>,
}
fn refuse(message: &str) -> MigrateError {
    MigrateError::GateBlocked(message.into())
}

fn validate_xml(text: &str) -> Result<()> {
    use quick_xml::{events::Event, Reader};
    let mut reader = Reader::from_str(text);
    let mut depth = 0usize;
    let mut roots = 0usize;
    loop {
        match reader
            .read_event()
            .map_err(|_| refuse("Tomcat server.xml is not well formed."))?
        {
            Event::Start(node) | Event::Empty(node) if depth == 0 => {
                roots += 1;
                if roots != 1 || node.name().as_ref() != "Server" {
                    return Err(refuse("Tomcat server.xml must have one Server root."));
                }
                for attr in node.attributes() {
                    let attr =
                        attr.map_err(|_| refuse("Tomcat server.xml has invalid attributes."))?;
                    if attr.value.contains(['>', '&']) {
                        return Err(refuse(
                            "Tomcat server.xml uses unsupported attribute syntax.",
                        ));
                    }
                }
                // Server must contain at least one connector; an empty root cannot.
                depth += 1;
            }
            Event::Start(node) => {
                for attr in node.attributes() {
                    let attr =
                        attr.map_err(|_| refuse("Tomcat server.xml has invalid attributes."))?;
                    if attr.value.contains(['>', '&']) {
                        return Err(refuse(
                            "Tomcat server.xml uses unsupported attribute syntax.",
                        ));
                    }
                }
                depth += 1;
            }
            Event::Empty(node) => {
                for attr in node.attributes() {
                    let attr =
                        attr.map_err(|_| refuse("Tomcat server.xml has invalid attributes."))?;
                    if attr.value.contains(['>', '&']) {
                        return Err(refuse(
                            "Tomcat server.xml uses unsupported attribute syntax.",
                        ));
                    }
                }
            }
            Event::End(_) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| refuse("Tomcat server.xml is not well formed."))?;
            }
            Event::DocType(_) | Event::CData(_) | Event::PI(_) => {
                return Err(refuse("Tomcat server.xml uses unsupported XML features."))
            }
            Event::Text(text)
                if depth == 0 && !text.as_ref().bytes().all(|b| b.is_ascii_whitespace()) =>
            {
                return Err(refuse("Tomcat server.xml has text outside the root."))
            }
            Event::Eof => {
                if depth != 0 || roots != 1 {
                    return Err(refuse("Tomcat server.xml is not well formed."));
                }
                break;
            }
            _ => {}
        }
    }
    Ok(())
}

fn parse_config(text: &str) -> Result<Config> {
    use crate::tomcat_update::server_xml::{attr, elements, mask_comments};
    if text.len() > 1_048_576 {
        return Err(refuse("Tomcat configuration is too large to verify."));
    }
    validate_xml(text)?;
    let (xml, _) = mask_comments(text);
    if xml.contains("<![CDATA[")
        || xml.contains("${")
        || xml.contains("<!ENTITY")
        || xml.contains("<!DOCTYPE")
        || xml.contains("portOffset")
    {
        return Err(refuse("Tomcat configuration uses dynamic values or a port offset; its ports cannot be verified."));
    }
    let servers = elements(&xml, "Server");
    if servers.len() != 1 {
        return Err(refuse(
            "Tomcat needs exactly one verifiable Server element.",
        ));
    }
    let server = servers[0].tag(&xml);
    let unique = |tag: &str| {
        let names = crate::tomcat_update::server_xml::attr_names(tag);
        let mut dedup = names.clone();
        dedup.sort();
        dedup.dedup();
        dedup.len() == names.len()
    };
    if !unique(server) {
        return Err(refuse("Tomcat Server attributes are ambiguous."));
    }
    let address = attr(server, "address");
    if address
        .as_deref()
        .is_some_and(|a| a != "127.0.0.1" && !a.eq_ignore_ascii_case("localhost"))
    {
        return Err(refuse("Tomcat shutdown address is not loopback."));
    }
    let raw = attr(server, "port").ok_or_else(|| refuse("Tomcat shutdown port is missing."))?;
    let shutdown = if raw == "-1" {
        None
    } else {
        let port = raw
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| refuse("Tomcat shutdown port is not a fixed port."))?;
        let token = attr(server, "shutdown")
            .ok_or_else(|| refuse("Tomcat shutdown command is missing."))?;
        if token.is_empty() || !token.is_ascii() || token.contains('&') || token.contains('<') {
            return Err(refuse("Tomcat shutdown command cannot be verified."));
        }
        Some((port, token))
    };
    let mut ports = Vec::new();
    if let Some((port, _)) = &shutdown {
        ports.push(*port);
    }
    let connectors = elements(&xml, "Connector");
    if connectors.is_empty() {
        return Err(refuse("No fixed Tomcat connector was found."));
    }
    for connector in connectors {
        let tag = connector.tag(&xml);
        if !unique(tag) {
            return Err(refuse("Tomcat connector attributes are ambiguous."));
        }
        let port = attr(tag, "port")
            .and_then(|v| v.parse::<u16>().ok())
            .filter(|p| *p > 0)
            .ok_or_else(|| refuse("A Tomcat connector has no fixed port."))?;
        if ports.contains(&port) {
            return Err(refuse("Tomcat configuration repeats a port."));
        }
        ports.push(port);
    }
    Ok(Config { shutdown, ports })
}

/// The instance identity includes creation time; an executable path alone is
/// never enough for Java shared by more than one Tomcat install.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg(test)]
struct Identity {
    pid: u32,
    created: u64,
    image: String,
    base: String,
    home: String,
}
#[cfg(test)]
fn same_instance(expected: &Identity, observed: &Identity, selected_root: &Path) -> bool {
    let root = crate::module_process::identity_key(selected_root);
    expected.pid == observed.pid
        && expected.created == observed.created
        && expected.image == observed.image
        && expected.base == root
        && observed.base == root
        && expected.home == root
        && observed.home == root
}

#[cfg(test)]
mod tests {
    use super::*;
    const STANDARD: &str = r#"<Server port="8005" shutdown="SHUTDOWN"><Service><Connector port="8080"/><Connector port="8009"/></Service></Server>"#;
    #[test]
    fn parses_fixed_ports_and_rejects_dynamic_configuration() {
        assert_eq!(parse_config(STANDARD).unwrap().ports, [8005, 8080, 8009]);
        assert!(parse_config(&STANDARD.replace("8080", "${http.port}")).is_err());
        assert!(parse_config(&STANDARD.replace("</Service>", "</Wrong>")).is_err());
        assert!(parse_config(&STANDARD.replace("<Server ", "<Server port=\"99\" ")).is_err());
        assert!(parse_config(
            &STANDARD.replace("<Service>", "<![CDATA[<Connector port=\"7\"/>]]><Service>")
        )
        .is_err());
        assert!(parse_config(&STANDARD.replace("<Server ", "<Server portOffset=\"1\" ")).is_err());
        assert!(parse_config(&STANDARD.replace("8005", "0")).is_err());
        assert!(
            parse_config(&STANDARD.replace("<Server ", "<Server address=\"192.0.2.1\" ")).is_err()
        );
        assert!(parse_config(&STANDARD.replace("8005", "-1"))
            .unwrap()
            .shutdown
            .is_none());
    }
    #[test]
    fn java_path_removes_windows_verbatim_prefix_without_changing_identity() {
        assert_eq!(
            java_path(Path::new(r"\\?\D:\xampp\tomcat")).unwrap(),
            Path::new(r"D:\xampp\tomcat")
        );
        assert_eq!(
            java_path(Path::new(r"\\?\UNC\server\share\tomcat")).unwrap(),
            Path::new(r"\\server\share\tomcat")
        );
        assert_eq!(
            java_path(Path::new(r"D:\xampp\tomcat")).unwrap(),
            Path::new(r"D:\xampp\tomcat")
        );
    }
    #[test]
    fn bootstrap_prerequisites_use_stock_library_path() {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-tomcat-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join("lib")).unwrap();
        for path in [
            "bin/bootstrap.jar",
            "bin/tomcat-juli.jar",
            "lib/catalina.jar",
        ] {
            std::fs::write(root.join(path), []).unwrap();
        }
        assert!(check_bootstrap(&root).is_ok());
        std::fs::remove_file(root.join("lib/catalina.jar")).unwrap();
        assert!(check_bootstrap(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn shared_java_and_reused_pid_do_not_prove_selected_instance() {
        let root = Path::new(r"D:\xampp\tomcat");
        let key = crate::module_process::identity_key(root);
        let expected = Identity {
            pid: 4,
            created: 10,
            image: "java".into(),
            base: key.clone(),
            home: key,
        };
        assert!(same_instance(&expected, &expected, root));
        let mut foreign = expected.clone();
        foreign.base = crate::module_process::identity_key(Path::new(r"D:\other\tomcat"));
        assert!(!same_instance(&expected, &foreign, root));
        let mut reused = expected.clone();
        reused.created += 1;
        assert!(!same_instance(&expected, &reused, root));
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Record {
    config_sha256: String,
    shutdown: Option<(u16, String)>,
    root: std::path::PathBuf,
    process: crate::module_process::Started,
}

#[derive(Debug, Clone)]
pub(crate) struct State {
    pub status: String,
    pub pid: Option<u32>,
    pub ports: Vec<u16>,
    pub can_start: bool,
    pub can_stop: bool,
    pub can_restart: bool,
    pub reason: Option<String>,
}

fn config(root: &Path) -> Result<Config> {
    let path = root.join("tomcat/conf/server.xml");
    let metadata = std::fs::metadata(&path)?;
    if metadata.len() > 1_048_576 {
        return Err(refuse("Tomcat configuration is too large to verify."));
    }
    parse_config(&std::fs::read_to_string(path)?)
}
fn config_hash(root: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    Ok(format!(
        "{:x}",
        Sha256::digest(std::fs::read(root.join("tomcat/conf/server.xml"))?)
    ))
}
// Java 8 rejects Windows' extended-length `\\?\` paths even though Rust's
// canonicalize returns them. Keep the resolved identity but pass Java the
// equivalent ordinary DOS/UNC spelling.
fn java_path(canonical: &Path) -> Result<std::path::PathBuf> {
    let text = canonical
        .to_str()
        .ok_or_else(|| refuse("The Tomcat path cannot be passed to Java."))?;
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return Ok(std::path::PathBuf::from(format!(r"\\{share}")));
    }
    Ok(std::path::PathBuf::from(
        text.strip_prefix(r"\\?\").unwrap_or(text),
    ))
}
fn home(root: &Path) -> Result<std::path::PathBuf> {
    java_path(&std::fs::canonicalize(root.join("tomcat"))?)
}
fn load_record(work: &Path) -> Result<Option<Record>> {
    let bytes = match std::fs::read(crate::module_process::record_path(work, "tomcat")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(refuse(
                "The Tomcat start record cannot be read; stop it manually before retrying.",
            ))
        }
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|_| {
        refuse("The Tomcat start record is invalid; stop it manually before retrying.")
    })
}
// Identity queries can fail briefly while Windows tears down a process. Only a
// successful process snapshot proving the PID absent establishes it exited.
#[cfg(windows)]
fn pid_present(pid: u32) -> std::io::Result<bool> {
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
        let mut ok = Process32FirstW(handle, &mut entry);
        while ok != 0 {
            if entry.th32ProcessID == pid {
                CloseHandle(handle);
                return Ok(true);
            }
            ok = Process32NextW(handle, &mut entry);
        }
        let error = std::io::Error::last_os_error();
        CloseHandle(handle);
        if error.raw_os_error() == Some(18) {
            Ok(false)
        } else {
            Err(error)
        }
    }
}
#[cfg(not(windows))]
fn pid_present(_: u32) -> std::io::Result<bool> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Windows process inventory unavailable",
    ))
}
fn absent_after_query_error(present: std::io::Result<bool>) -> Result<bool> {
    present
        .map(|found| !found)
        .map_err(|_| refuse("Tomcat's process state could not be verified after shutdown."))
}
fn live_record(root: &Path, work: &Path) -> Result<Option<Record>> {
    let Some(record) = load_record(work)? else {
        return Ok(None);
    };
    let (exe, created) = match crate::owned_process::process_identity(record.process.pid) {
        Ok(value) => value,
        Err(_) => {
            if absent_after_query_error(pid_present(record.process.pid))? {
                return Ok(None);
            }
            return Err(refuse(
                "Tomcat process identity could not be read; refresh or stop it manually.",
            ));
        }
    };
    if !record_matches_root(&record, root, &exe, created)? {
        return Ok(None);
    }
    Ok(Some(record))
}

fn record_matches_root(record: &Record, root: &Path, exe: &Path, created: u64) -> Result<bool> {
    if created != record.process.creation_time
        || crate::module_process::identity_key(exe)
            != crate::module_process::identity_key(&record.process.exe)
    {
        return Ok(false);
    }
    if crate::module_process::identity_key(&record.root)
        != crate::module_process::identity_key(root)
    {
        return Err(refuse(&format!("This work folder records a running Tomcat for {}. Stop that Tomcat before starting another here, or use a different work folder.", record.root.display())));
    }
    Ok(true)
}
fn owners(port: u16) -> Result<Vec<u32>> {
    Ok(crate::modules_tcp::listeners()?
        .into_iter()
        .filter(|(p, _)| *p == port)
        .map(|(_, pid)| pid)
        .collect())
}
fn verify_owner(record: &Record, port: u16) -> Result<()> {
    let (image, created) = crate::owned_process::process_identity(record.process.pid)
        .map_err(|_| refuse("Tomcat process identity is unavailable."))?;
    if created != record.process.creation_time
        || crate::module_process::identity_key(&image)
            != crate::module_process::identity_key(&record.process.exe)
    {
        return Err(refuse("Tomcat process identity changed."));
    }
    let found = owners(port)?;
    if found.is_empty() || found.iter().any(|pid| *pid != record.process.pid) {
        return Err(refuse(
            "The shutdown listener is not owned exclusively by this Tomcat instance.",
        ));
    }
    Ok(())
}

/// A missing record plus an occupied configured port is deliberately Unknown:
/// a shared Java image or a foreign server is not proof of this instance.
fn inspect_with(
    load: impl FnOnce() -> Result<Option<Record>>,
    read_config: impl FnOnce() -> Result<Config>,
    listeners: &[(u16, u32)],
) -> Result<State> {
    if let Some(record) = load()? {
        let stop = record.shutdown.as_ref().is_some_and(|(port, _)| {
            let owners: Vec<_> = listeners
                .iter()
                .filter(|(p, _)| p == port)
                .map(|(_, pid)| *pid)
                .collect();
            !owners.is_empty() && owners.iter().all(|pid| *pid == record.process.pid)
        });
        let read = read_config();
        let invalid = read.is_err();
        let restart = stop
            && read.as_ref().is_ok_and(|cfg| {
                cfg.shutdown.is_some()
                    && cfg.ports.iter().all(|port| {
                        listeners
                            .iter()
                            .filter(|(p, _)| p == port)
                            .all(|(_, pid)| *pid == record.process.pid)
                    })
            });
        let ports = read.map(|c| c.ports).unwrap_or_default();
        let reason = if !stop {
            Some("The shutdown listener is disabled or its owner could not be verified; stop Tomcat manually.".into())
        } else if invalid {
            Some("The current Tomcat configuration could not be read; Stop still uses the verified launch-time settings.".into())
        } else if !restart {
            Some("Restart is unavailable because the current configuration has no usable shutdown port or a configured port is held by another process.".into())
        } else {
            None
        };
        return Ok(State {
            status: "Running".into(),
            pid: Some(record.process.pid),
            ports,
            can_start: false,
            can_stop: stop,
            can_restart: restart,
            reason,
        });
    }
    let cfg = read_config()?;
    let busy = cfg
        .ports
        .iter()
        .any(|p| listeners.iter().any(|(port, _)| p == port));
    if busy {
        Ok(State { status: "Unknown".into(), pid: None, ports: cfg.ports, can_start: false, can_stop: false, can_restart: false,
            reason: Some("A configured port is occupied by an unverified process. Stop a manually started Tomcat using its own controls.".into()) })
    } else {
        Ok(State { status: "Stopped".into(), pid: None, ports: cfg.ports, can_start: cfg.shutdown.is_some(), can_stop: false, can_restart: false,
            reason: cfg.shutdown.is_none().then(|| "Tomcat shutdown is disabled; enable its loopback shutdown port before starting it here.".into()) })
    }
}
/// Uses the caller's inventory for this refresh. `live_record` independently
/// checks the process identity; shutdown rechecks listener and identity live.
pub(crate) fn inspect(root: &Path, work: &Path, listeners: &[(u16, u32)]) -> Result<State> {
    inspect_with(|| live_record(root, work), || config(root), listeners)
}

trait StartEnv {
    fn spawn(&mut self) -> Result<crate::module_process::Started>;
    fn save(&mut self, process: &crate::module_process::Started) -> Result<()>;
    fn healthy(&mut self, process: &crate::module_process::Started) -> Result<bool>;
    fn pause(&mut self);
    fn failure(&self) -> String;
}
fn start_with(env: &mut dyn StartEnv, attempts: usize) -> Result<String> {
    crate::jobs::check_cancelled()?;
    crate::jobs::uncancellable(|| {
        let process = env.spawn()?;
        env.save(&process).map_err(|_| MigrateError::Other(format!("Tomcat started as PID {} but its record could not be saved. Stop it manually before retrying.", process.pid)))?;
        for _ in 0..attempts {
            if env.healthy(&process)? {
                return Ok(format!("Tomcat started (PID {}).", process.pid));
            }
            env.pause();
        }
        Err(MigrateError::Other(env.failure()))
    })
}
fn startup_ready(cfg: &Config, mut ready: impl FnMut(u16, bool) -> bool) -> bool {
    let Some((shutdown, _)) = &cfg.shutdown else {
        return false;
    };
    let mut application = cfg.ports.iter().filter(|port| *port != shutdown).peekable();
    application.peek().is_some()
        && ready(*shutdown, false)
        && application.all(|port| ready(*port, true))
}
struct LiveStart<'a> {
    root: &'a Path,
    work: &'a Path,
    base: &'a Path,
    exe: &'a Path,
    args: Vec<String>,
    hash: String,
    cfg: Config,
    canonical_root: std::path::PathBuf,
}
impl StartEnv for LiveStart<'_> {
    fn spawn(&mut self) -> Result<crate::module_process::Started> {
        use crate::module_process::ProcessControl;
        crate::module_process::LiveProcesses
            .start_detached_clean_java(self.exe, &self.args, self.base)
    }
    fn save(&mut self, process: &crate::module_process::Started) -> Result<()> {
        let record = Record {
            config_sha256: self.hash.clone(),
            shutdown: self.cfg.shutdown.clone(),
            root: self.canonical_root.clone(),
            process: process.clone(),
        };
        crate::safety_io::atomic_write_private(
            &crate::module_process::record_path(self.work, "tomcat"),
            &serde_json::to_vec_pretty(&record)?,
        )?;
        Ok(())
    }
    fn healthy(&mut self, process: &crate::module_process::Started) -> Result<bool> {
        let record = Record {
            config_sha256: self.hash.clone(),
            shutdown: self.cfg.shutdown.clone(),
            root: self.canonical_root.clone(),
            process: process.clone(),
        };
        Ok(startup_ready(&self.cfg, |port, application| {
            verify_owner(&record, port).is_ok()
                && (!application
                    || std::net::TcpStream::connect_timeout(
                        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                        std::time::Duration::from_millis(500),
                    )
                    .is_ok())
        }))
    }
    fn pause(&mut self) {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    fn failure(&self) -> String {
        crate::failure_logs::append("Tomcat started but its own listener did not become ready; it was not terminated. Check it before retrying.", self.root, &[crate::failure_logs::Server::Tomcat])
    }
}

fn record_write_preflight(work: &Path) -> Result<()> {
    let probe = crate::module_process::record_path(work, "tomcat-record-preflight");
    crate::safety_io::atomic_write_private(&probe, b"record preflight")?;
    std::fs::remove_file(probe)?;
    Ok(())
}
fn restart_commit(
    preflight: impl FnOnce() -> Result<()>,
    stop: impl FnOnce() -> Result<String>,
    start: impl FnOnce() -> Result<String>,
) -> Result<String> {
    preflight()?;
    crate::jobs::check_cancelled()?;
    crate::jobs::uncancellable(|| {
        stop()?;
        start()
    })
}

pub(crate) fn start(root: &Path, work: &Path) -> Result<String> {
    let cfg = config(root)?;
    if cfg.shutdown.is_none() {
        return Err(refuse("Tomcat shutdown is disabled; enable its loopback shutdown port before starting it here."));
    }
    if live_record(root, work)?.is_some() {
        return Err(refuse("Tomcat is already running."));
    }
    if cfg
        .ports
        .iter()
        .any(|p| owners(*p).map_or(true, |v| !v.is_empty()))
    {
        return Err(refuse("A Tomcat port is occupied or could not be checked."));
    }
    let base = home(root)?;
    let canonical_root = std::fs::canonicalize(root)?;
    let hash = config_hash(root)?;
    record_write_preflight(work)?;
    let java = crate::tomcat_update::java::control_panel_java(
        &crate::tomcat_update::java::WindowsRegistry,
        &|key| std::env::var(key).ok(),
        &crate::tomcat_update::java::read_home_live,
    )
    .java
    .ok_or_else(|| refuse("Java for Tomcat was not found."))?;
    let exe = java.path.join("bin/java.exe");
    if !exe.is_file() {
        return Err(refuse("The selected Java executable is missing."));
    }
    let mut check = crate::tomcat_update::test_instance::bootstrap_command(
        &exe,
        java.feature,
        &base,
        &base,
        "configtest",
    );
    for name in [
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
        "JDK_JAVA_OPTIONS",
        "CLASSPATH",
        "CATALINA_OPTS",
        "JAVA_OPTS",
    ] {
        check.env_remove(name);
    }
    let checked =
        crate::platform::output_with_timeout(&mut check, std::time::Duration::from_secs(30))?;
    if !checked.status.success()
        || !crate::tomcat_update::prepare::parse_log(&format!(
            "{}\n{}",
            String::from_utf8_lossy(&checked.stdout),
            String::from_utf8_lossy(&checked.stderr)
        ))
        .0
        .is_empty()
    {
        return Err(refuse(
            "Tomcat configuration test failed; check its configuration and logs.",
        ));
    }
    if cfg
        .ports
        .iter()
        .any(|p| owners(*p).map_or(true, |v| !v.is_empty()))
    {
        return Err(refuse("A Tomcat port became occupied before starting."));
    }
    if config_hash(root)? != hash {
        return Err(refuse(
            "Tomcat configuration changed during the start check.",
        ));
    }
    let command = crate::tomcat_update::test_instance::bootstrap_command(
        &exe,
        java.feature,
        &base,
        &base,
        "start",
    );
    let args = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    start_with(
        &mut LiveStart {
            root,
            work,
            base: &base,
            exe: &exe,
            args,
            hash,
            cfg,
            canonical_root,
        },
        80,
    )
}

#[cfg(windows)]
fn windows_args(command: &str) -> Result<Vec<String>> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW};
    let wide: Vec<u16> = std::ffi::OsStr::new(command.trim())
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut count = 0;
    // SAFETY: the input is NUL terminated and count is writable. The returned
    // array and strings remain owned by Windows until LocalFree below.
    let ptr = unsafe { CommandLineToArgvW(wide.as_ptr(), &mut count) };
    if ptr.is_null() || count <= 0 {
        return Err(refuse("Tomcat command line could not be parsed."));
    }
    let mut args = Vec::new();
    for i in 0..count as usize {
        let value = unsafe { *ptr.add(i) };
        let mut len = 0usize;
        while unsafe { *value.add(len) } != 0 {
            len += 1;
        }
        let text = unsafe { std::slice::from_raw_parts(value, len) };
        args.push(
            std::ffi::OsString::from_wide(text)
                .to_string_lossy()
                .into_owned(),
        );
    }
    unsafe {
        LocalFree(ptr.cast());
    }
    Ok(args)
}
#[cfg(not(windows))]
fn windows_args(_: &str) -> Result<Vec<String>> {
    Err(refuse("Tomcat process inspection requires Windows."))
}

fn verify_command_line(record: &Record, base: &Path) -> Result<()> {
    let script = format!("$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new(); (Get-CimInstance Win32_Process -Filter 'ProcessId = {}').CommandLine", record.process.pid);
    let output = crate::services::powershell_output(&script)
        .map_err(|_| refuse("Tomcat command line could not be read; stop it manually."))?;
    if !output.status.success() {
        return Err(refuse(
            "Tomcat command line could not be read; stop it manually.",
        ));
    }
    let command = String::from_utf8(output.stdout)
        .map_err(|_| refuse("Tomcat command line could not be decoded."))?;
    let args = windows_args(&command)?;
    let expected = crate::module_process::identity_key(base);
    for key in ["-Dcatalina.base=", "-Dcatalina.home="] {
        let matches: Vec<_> = args
            .iter()
            .filter_map(|arg| arg.strip_prefix(key))
            .collect();
        if matches.len() != 1
            || crate::module_process::identity_key(Path::new(matches[0])) != expected
        {
            return Err(refuse(
                "Tomcat command line does not prove this installation.",
            ));
        }
    }
    if !args
        .iter()
        .any(|arg| arg == "org.apache.catalina.startup.Bootstrap")
    {
        return Err(refuse("Tomcat Bootstrap could not be verified."));
    }
    Ok(())
}

trait ShutdownEnv {
    fn verify(&mut self) -> Result<()>;
    fn connect(&mut self) -> Result<()>;
    fn send(&mut self) -> Result<()>;
    fn wait(&mut self) -> Result<String>;
}
fn shutdown_with(env: &mut dyn ShutdownEnv) -> Result<String> {
    env.verify()?;
    env.connect()?;
    env.verify()?;
    crate::jobs::check_cancelled()?;
    crate::jobs::uncancellable(|| {
        env.send()?;
        env.wait()
    })
}
fn wait_for_exit(
    mut exited: impl FnMut() -> Result<bool>,
    mut pause: impl FnMut(),
    attempts: usize,
) -> Result<String> {
    for _ in 0..attempts {
        if exited()? {
            return Ok("Tomcat stopped cleanly.".into());
        }
        pause();
    }
    Err(refuse(
        "Tomcat did not stop after the shutdown command. It was not forcibly terminated.",
    ))
}
struct LiveShutdown<'a> {
    record: &'a Record,
    base: &'a Path,
    port: u16,
    token: &'a str,
    stream: Option<std::net::TcpStream>,
}
impl ShutdownEnv for LiveShutdown<'_> {
    fn verify(&mut self) -> Result<()> {
        verify_command_line(self.record, self.base)?;
        verify_owner(self.record, self.port)
    }
    fn connect(&mut self) -> Result<()> {
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], self.port));
        let stream =
            std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(2))?;
        stream.set_write_timeout(Some(std::time::Duration::from_secs(2)))?;
        self.stream = Some(stream);
        Ok(())
    }
    fn send(&mut self) -> Result<()> {
        use std::io::Write;
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| refuse("Tomcat shutdown connection is missing."))?;
        stream.write_all(self.token.as_bytes())?;
        stream.shutdown(std::net::Shutdown::Write)?;
        Ok(())
    }
    fn wait(&mut self) -> Result<String> {
        wait_for_exit(
            || match crate::owned_process::process_identity(self.record.process.pid) {
                Ok((image, created)) => Ok(created != self.record.process.creation_time
                    || crate::module_process::identity_key(&image)
                        != crate::module_process::identity_key(&self.record.process.exe)),
                Err(_) => absent_after_query_error(pid_present(self.record.process.pid)),
            },
            || std::thread::sleep(std::time::Duration::from_millis(250)),
            60,
        )
    }
}
pub(crate) fn stop(root: &Path, work: &Path) -> Result<String> {
    let record = live_record(root, work)?
        .ok_or_else(|| refuse("This Tomcat was not started by Toolbox; stop it manually."))?;
    let (port, command) = record.shutdown.clone().ok_or_else(|| {
        refuse("Tomcat's launch-time shutdown port is disabled; stop it manually.")
    })?;
    let base = home(root)?;
    shutdown_with(&mut LiveShutdown {
        record: &record,
        base: &base,
        port,
        token: &command,
        stream: None,
    })
}

fn check_bootstrap(base: &Path) -> Result<()> {
    for path in [
        base.join("bin/bootstrap.jar"),
        base.join("bin/tomcat-juli.jar"),
        base.join("lib/catalina.jar"),
    ] {
        if !path.is_file() {
            return Err(refuse(
                "Tomcat bootstrap files are missing; the running server was not stopped.",
            ));
        }
    }
    Ok(())
}

fn check_java_compatibility(version: Option<&str>, feature: Option<u32>) -> Result<()> {
    let version = version.ok_or_else(|| refuse("Tomcat's installed version could not be determined; the running server was not stopped."))?;
    let parts: Vec<_> = version.split('.').collect();
    let line = match parts.as_slice() {
        ["8", "5", ..] => "8.5",
        ["9", "0", ..] => "9.0",
        ["10", "1", ..] => "10.1",
        ["11", "0", ..] => "11.0",
        _ => return Err(refuse("This Tomcat version's Java requirements are unknown; the running server was not stopped.")),
    };
    let minimum = if line == "8.5" {
        7
    } else {
        crate::tomcat_update::java::java_needed(line)
            .ok_or_else(|| refuse("Tomcat's Java requirements could not be determined."))?
    };
    match feature {
        Some(actual) if actual >= minimum => Ok(()),
        Some(actual) => Err(refuse(&format!("Tomcat {line} needs Java {minimum} or newer; the selected Java is {actual}. The running server was not stopped."))),
        None => Err(refuse("The selected Java version could not be determined; the running server was not stopped.")),
    }
}

/// Restart validates the next configuration and its port ownership before
/// stopping the old process. A change during validation is refused.
pub(crate) fn restart(root: &Path, work: &Path) -> Result<String> {
    let next = config(root)?;
    if next.shutdown.is_none() {
        return Err(refuse("Tomcat shutdown is disabled in the new configuration; the running server was not stopped."));
    }
    let hash = config_hash(root)?;
    let record = live_record(root, work)?
        .ok_or_else(|| refuse("This Tomcat was not started by Toolbox; stop it manually."))?;
    let shutdown = record
        .shutdown
        .as_ref()
        .ok_or_else(|| refuse("Tomcat's launch-time shutdown port is disabled; stop it manually."))?
        .0;
    verify_command_line(&record, &home(root)?)?;
    verify_owner(&record, shutdown)?;
    for port in &next.ports {
        if owners(*port)?.iter().any(|pid| *pid != record.process.pid) {
            return Err(refuse(
                "A port needed by the new Tomcat configuration is held by another process.",
            ));
        }
    }
    let base = home(root)?;
    let java = crate::tomcat_update::java::control_panel_java(
        &crate::tomcat_update::java::WindowsRegistry,
        &|key| std::env::var(key).ok(),
        &crate::tomcat_update::java::read_home_live,
    )
    .java
    .ok_or_else(|| refuse("Java for Tomcat was not found."))?;
    let exe = java.path.join("bin/java.exe");
    if !exe.is_file() {
        return Err(refuse("The selected Java executable is missing."));
    }
    check_java_compatibility(
        crate::extra_components::tomcat_version(&base).as_deref(),
        java.feature,
    )?;
    check_bootstrap(&base)?;
    if config_hash(root)? != hash {
        return Err(refuse(
            "Tomcat configuration changed during the restart check.",
        ));
    }
    restart_commit(
        || record_write_preflight(work),
        || stop(root, work),
        || start(root, work),
    )
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;
    #[derive(Default)]
    struct Fake {
        calls: Vec<&'static str>,
        fail_verify: usize,
        verifications: usize,
    }
    impl ShutdownEnv for Fake {
        fn verify(&mut self) -> Result<()> {
            self.calls.push("verify");
            self.verifications += 1;
            if self.verifications == self.fail_verify {
                Err(refuse("identity changed"))
            } else {
                Ok(())
            }
        }
        fn connect(&mut self) -> Result<()> {
            self.calls.push("connect");
            Ok(())
        }
        fn send(&mut self) -> Result<()> {
            self.calls.push("send");
            Ok(())
        }
        fn wait(&mut self) -> Result<String> {
            self.calls.push("wait");
            Ok("stopped".into())
        }
    }
    #[test]
    fn changed_identity_after_connect_never_sends_shutdown() {
        let mut fake = Fake {
            fail_verify: 2,
            ..Default::default()
        };
        assert!(shutdown_with(&mut fake).is_err());
        assert_eq!(fake.calls, ["verify", "connect", "verify"]);
    }
    #[test]
    fn unverified_identity_never_opens_shutdown_connection() {
        let mut fake = Fake {
            fail_verify: 1,
            ..Default::default()
        };
        assert!(shutdown_with(&mut fake).is_err());
        assert_eq!(fake.calls, ["verify"]);
    }
    #[test]
    fn proven_identity_is_rechecked_before_shutdown() {
        let mut fake = Fake::default();
        assert_eq!(shutdown_with(&mut fake).unwrap(), "stopped");
        assert_eq!(fake.calls, ["verify", "connect", "verify", "send", "wait"]);
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;
    #[derive(Default)]
    struct Fake {
        calls: Vec<&'static str>,
        healthy: bool,
        save_fails: bool,
    }
    impl StartEnv for Fake {
        fn spawn(&mut self) -> Result<crate::module_process::Started> {
            self.calls.push("spawn");
            Ok(crate::module_process::Started {
                pid: 42,
                creation_time: 9,
                exe: "java.exe".into(),
            })
        }
        fn save(&mut self, _: &crate::module_process::Started) -> Result<()> {
            self.calls.push("save");
            if self.save_fails {
                Err(refuse("write failed"))
            } else {
                Ok(())
            }
        }
        fn healthy(&mut self, _: &crate::module_process::Started) -> Result<bool> {
            self.calls.push("health");
            Ok(self.healthy)
        }
        fn pause(&mut self) {
            self.calls.push("pause");
        }
        fn failure(&self) -> String {
            "own listener timed out; log tail".into()
        }
    }
    #[test]
    fn detached_start_records_identity_before_checking_own_health() {
        let mut fake = Fake {
            healthy: true,
            ..Default::default()
        };
        assert!(start_with(&mut fake, 2).unwrap().contains("42"));
        assert_eq!(fake.calls, ["spawn", "save", "health"]);
    }
    #[test]
    fn health_timeout_keeps_record_and_returns_diagnostic() {
        let mut fake = Fake::default();
        assert!(start_with(&mut fake, 2)
            .unwrap_err()
            .to_string()
            .contains("log tail"));
        assert_eq!(
            fake.calls,
            ["spawn", "save", "health", "pause", "health", "pause"]
        );
    }
    #[test]
    fn record_failure_reports_pid_and_never_checks_health() {
        let mut fake = Fake {
            save_fails: true,
            ..Default::default()
        };
        assert!(start_with(&mut fake, 2)
            .unwrap_err()
            .to_string()
            .contains("42"));
        assert_eq!(fake.calls, ["spawn", "save"]);
    }
}

#[cfg(test)]
mod review_regressions {
    use super::*;
    fn scratch() -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-tomcat-review-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        root
    }
    fn record() -> Record {
        Record {
            config_sha256: "test".into(),
            shutdown: Some((8005, "STOP".into())),
            root: "fixture".into(),
            process: crate::module_process::Started {
                pid: 42,
                creation_time: 7,
                exe: "java.exe".into(),
            },
        }
    }
    #[test]
    fn live_record_for_another_root_is_preserved_but_reused_pid_is_not_live() {
        let record = record();
        let exe = record.process.exe.clone();
        let owner = record.root.clone();
        assert!(record_matches_root(&record, &owner, &exe, 7).unwrap());
        let error = record_matches_root(&record, Path::new("other-install"), &exe, 7)
            .unwrap_err()
            .to_string();
        assert!(error.contains("fixture"));
        assert!(!record_matches_root(&record, Path::new("other-install"), &exe, 8).unwrap());
        assert!(!record_matches_root(
            &record,
            Path::new("other-install"),
            Path::new("other.exe"),
            7
        )
        .unwrap());
    }
    #[test]
    fn malformed_or_unreadable_record_is_not_absence() {
        let work = scratch();
        assert!(load_record(&work).unwrap().is_none());
        let file = crate::module_process::record_path(&work, "tomcat");
        std::fs::write(&file, b"broken").unwrap();
        assert!(load_record(&work).is_err());
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(load_record(&work).is_err());
        std::fs::remove_dir_all(work).unwrap();
    }
    #[test]
    fn invalid_edited_configuration_does_not_hide_safe_owned_stop() {
        let state = inspect_with(
            || Ok(Some(record())),
            || Err(refuse("bad edit")),
            &[(8005, 42)],
        )
        .unwrap();
        assert_eq!(state.status, "Running");
        assert!(state.can_stop);
        assert!(!state.can_restart);
        assert!(state.ports.is_empty());
        assert!(state.reason.unwrap().contains("configuration"));
    }
    #[test]
    fn restart_record_preflight_failure_never_stops_old_process() {
        let touched = std::cell::Cell::new(false);
        let result = restart_commit(
            || Err(refuse("record unavailable")),
            || {
                touched.set(true);
                Ok("stopped".into())
            },
            || Ok("started".into()),
        );
        assert!(result.is_err());
        assert!(!touched.get());
    }
    #[test]
    fn restart_rejects_incompatible_or_unknown_java_before_stop() {
        let touched = std::cell::Cell::new(false);
        for (version, feature) in [
            (Some("10.1.34"), Some(8)),
            (Some("11.0.3"), Some(11)),
            (Some("10.1.34"), None),
            (None, Some(17)),
        ] {
            let result = restart_commit(
                || check_java_compatibility(version, feature),
                || {
                    touched.set(true);
                    Ok("stopped".into())
                },
                || Ok("started".into()),
            );
            assert!(result.is_err());
            assert!(!touched.get());
        }
        assert!(check_java_compatibility(Some("8.5.96"), Some(8)).is_ok());
        assert!(check_java_compatibility(Some("10.1.34"), Some(11)).is_ok());
        assert!(check_java_compatibility(Some("11.0.3"), Some(17)).is_ok());
    }
    #[test]
    fn teardown_retries_unreadable_present_process_until_pid_is_absent() {
        let mut probes = [true, false].into_iter();
        let mut pauses = 0;
        let result = wait_for_exit(
            || absent_after_query_error(Ok(probes.next().unwrap())),
            || pauses += 1,
            3,
        );
        assert_eq!(result.unwrap(), "Tomcat stopped cleanly.");
        assert_eq!(pauses, 1);
    }
    #[test]
    fn failed_identity_query_only_accepts_a_proven_absent_pid() {
        assert!(absent_after_query_error(Ok(false)).unwrap());
        assert!(!absent_after_query_error(Ok(true)).unwrap());
        assert!(
            absent_after_query_error(Err(std::io::Error::other("snapshot unavailable"))).is_err()
        );
    }
    #[test]
    fn readiness_requires_owned_shutdown_and_application_listeners() {
        let cfg = Config {
            shutdown: Some((8005, "STOP".into())),
            ports: vec![8005, 8080],
        };
        assert!(!startup_ready(&cfg, |port, _| port == 8080));
        assert!(!startup_ready(&cfg, |port, _| port == 8005));
        assert!(startup_ready(&cfg, |_, _| true));
        let multiple = Config {
            shutdown: Some((8005, "STOP".into())),
            ports: vec![8005, 8080, 8009],
        };
        assert!(!startup_ready(&multiple, |port, _| port != 8080));
        assert!(!startup_ready(&multiple, |port, _| port != 8009));
        assert!(startup_ready(&multiple, |_, _| true));
        let shutdown_only = Config {
            shutdown: Some((8005, "STOP".into())),
            ports: vec![8005],
        };
        assert!(!startup_ready(&shutdown_only, |_, _| true));
    }
}
