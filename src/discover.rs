use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XamppInstall {
    pub root: PathBuf,
    pub apache: Option<ComponentInfo>,
    pub mysql: Option<ComponentInfo>,
    pub php: Option<ComponentInfo>,
    pub htdocs: PathBuf,
    pub services: Vec<ServiceInfo>,
    pub detected_databases: Vec<String>,
    /// Set when database discovery (SHOW DATABASES) was attempted but failed
    /// (unreachable/unauthenticated server) — distinguishes that from an
    /// install that genuinely has zero user databases.
    #[serde(default)]
    pub database_discovery_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentInfo {
    pub path: PathBuf,
    pub version_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceInfo {
    pub name: String,
    pub state: String,
    pub image_path: String,
}

pub const COMMON_ROOTS: &[&str] = &[
    r"C:\xampp",
    r"D:\xampp",
    r"E:\xampp",
    r"C:\Program Files\xampp",
    r"C:\Program Files (x86)\xampp",
];

pub fn discover(xampp_root: Option<&Path>) -> Result<XamppInstall> {
    let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
    discover_with_password(xampp_root, password.as_deref())
}

/// `discover` with an explicit root password for the database listing,
/// for callers holding one in memory (the GUI) rather than in the env.
pub fn discover_with_password(
    xampp_root: Option<&Path>,
    db_password: Option<&str>,
) -> Result<XamppInstall> {
    let root = match xampp_root {
        Some(p) => {
            if !is_probable_xampp(p) {
                return Err(MigrateError::InstallNotFound(p.display().to_string()));
            }
            p.to_path_buf()
        }
        None => auto_detect_root()?,
    };

    let apache = component_version(&root.join("apache").join("bin").join("httpd.exe"));
    let mysql = component_version(&root.join("mysql").join("bin").join("mysqld.exe"));
    let php = component_version(&root.join("php").join("php.exe"));

    let services = list_xampp_services(&root);
    let (databases, database_discovery_error) =
        match list_databases_with_password(&root, db_password) {
            Ok(dbs) => (dbs, None),
            Err(e) => (Vec::new(), Some(e.to_string())),
        };

    let htdocs = root.join("htdocs");
    Ok(XamppInstall {
        root,
        apache,
        mysql,
        php,
        htdocs,
        services,
        detected_databases: databases,
        database_discovery_error,
    })
}

pub fn auto_detect_root() -> Result<PathBuf> {
    for candidate in COMMON_ROOTS {
        let p = PathBuf::from(candidate);
        if is_probable_xampp(&p) {
            return Ok(p);
        }
    }

    if let Ok(services) = list_services_via_sc() {
        for svc in services {
            if let Some(root) = xampp_root_from_image_path(&svc.image_path) {
                if is_probable_xampp(&root) {
                    return Ok(root);
                }
            }
        }
    }

    Err(MigrateError::InstallNotFound(
        "no XAMPP root found (use --xampp-root)".into(),
    ))
}

pub fn is_probable_xampp(root: &Path) -> bool {
    root.is_dir()
        && root.join("apache").is_dir()
        && root.join("mysql").is_dir()
        && root.join("php").is_dir()
        && root.join("htdocs").is_dir()
}

fn component_version(exe: &Path) -> Option<ComponentInfo> {
    if !exe.is_file() {
        return None;
    }
    let hint = run_version_cmd(exe);
    Some(ComponentInfo {
        path: exe.to_path_buf(),
        version_hint: hint,
    })
}

fn run_version_cmd(exe: &Path) -> String {
    let stem = exe
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let is_mysqld = stem.starts_with("mysql");
    let is_php = stem == "php";
    let mut cmd = crate::platform::command(exe);
    if is_mysqld {
        cmd.arg("--version");
    } else {
        // Version discovery only: skip php.ini and extensions so a broken
        // curl/openssl DLL can't block preparation with a modal dialog.
        if is_php {
            cmd.arg("-n");
        }
        cmd.arg("-v");
    }
    let output = crate::platform::output_with_timeout(&mut cmd, crate::platform::PROBE_TIMEOUT);
    match output {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let combined = if stdout.trim().is_empty() {
                stderr
            } else {
                stdout
            };
            combined
                .lines()
                .take(3)
                .collect::<Vec<_>>()
                .join(" | ")
                .trim()
                .to_string()
        }
        Err(e) => format!("version check failed: {e}"),
    }
}

fn list_xampp_services(root: &Path) -> Vec<ServiceInfo> {
    list_services_via_sc()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| crate::services::service_runs_from(s, root))
        .collect()
}

/// Every Win32 service with its state and command line. One PowerShell/CIM
/// call (the path qualified on real installs and the VM); if PowerShell is
/// unavailable or returns something unparseable, the service control
/// manager is asked directly, so discovery never silently returns nothing.
/// Both report states as CIM names (`Running`, `Stopped`, `Stop Pending`…)
/// and both are Unicode end to end.
pub fn list_services_via_sc() -> std::io::Result<Vec<ServiceInfo>> {
    match list_services_via_cim() {
        // CIM can hide a command line from a standard user; ownership checks
        // ("does a service run from this folder") then miss that service.
        Ok(services) if services.iter().any(|s| s.image_path.trim().is_empty()) => {
            list_services_via_scm().or(Ok(services))
        }
        Ok(services) => Ok(services),
        Err(_) => list_services_via_scm(),
    }
}

fn list_services_via_cim() -> std::io::Result<Vec<ServiceInfo>> {
    let output = crate::platform::output_with_timeout(
        &mut crate::platform::powershell(
            "Get-CimInstance Win32_Service | Select-Object Name,State,PathName | ConvertTo-Json -Compress",
        ),
        crate::platform::PROBE_TIMEOUT,
    )?;
    if !output.status.success() {
        return Err(std::io::Error::other(
            "powershell Get-CimInstance Win32_Service failed",
        ));
    }
    parse_cim_services_json(&String::from_utf8_lossy(&output.stdout))
}

#[derive(Deserialize)]
struct CimService {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "State")]
    state: Option<String>,
    #[serde(rename = "PathName")]
    path_name: Option<String>,
}

/// `ConvertTo-Json` collapses a single-element pipeline result to a bare
/// object instead of a one-element array — a well-known PowerShell gotcha —
/// so both shapes have to be accepted here.
fn parse_cim_services_json(text: &str) -> std::io::Result<Vec<ServiceInfo>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(std::io::Error::other("empty CIM service list output"));
    }
    let raw: serde_json::Value = serde_json::from_str(trimmed).map_err(std::io::Error::other)?;
    let items: Vec<CimService> = match raw {
        serde_json::Value::Array(_) => {
            serde_json::from_value(raw).map_err(std::io::Error::other)?
        }
        other => vec![serde_json::from_value(other).map_err(std::io::Error::other)?],
    };
    Ok(items
        .into_iter()
        .map(|c| ServiceInfo {
            name: c.name.unwrap_or_default(),
            state: c.state.unwrap_or_default(),
            image_path: c.path_name.unwrap_or_default(),
        })
        .collect())
}

/// The state names `Win32_Service` uses, so callers see one vocabulary
/// whichever path listed the services.
fn service_state_name(state: u32) -> &'static str {
    match state {
        1 => "Stopped",
        2 => "Start Pending",
        3 => "Stop Pending",
        4 => "Running",
        5 => "Continue Pending",
        6 => "Pause Pending",
        7 => "Paused",
        _ => "Unknown",
    }
}

/// The fallback: `EnumServicesStatusExW` plus `QueryServiceConfigW` per
/// service. Replaces parsing `sc.exe` text, which came in the console's OEM
/// code page (mangling non-ASCII install paths) and whose `STATE` line no
/// caller could compare against.
#[cfg(windows)]
pub(crate) fn list_services_via_scm() -> std::io::Result<Vec<ServiceInfo>> {
    list_services_via_scm_bounded(usize::MAX)
}

#[cfg(windows)]
pub(crate) fn list_services_via_scm_bounded(limit: usize) -> std::io::Result<Vec<ServiceInfo>> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_MORE_DATA};
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, ENUM_SERVICE_STATUS_PROCESSW,
        SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE,
        SERVICE_STATE_ALL, SERVICE_WIN32,
    };
    struct Handle(SC_HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: a handle this function opened and owns.
            unsafe { CloseServiceHandle(self.0) };
        }
    }
    // SAFETY: null machine and database names mean the local active database.
    let scm = unsafe {
        OpenSCManagerW(
            std::ptr::null(),
            std::ptr::null(),
            SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE,
        )
    };
    if scm.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let scm = Handle(scm);
    let mut services = Vec::new();
    let mut command_bytes = 0usize;
    let mut resume = 0u32;
    // u64 elements keep the records the API writes at the start suitably aligned.
    let mut buffer: Vec<u64> = vec![0; 32 * 1024];
    loop {
        let (mut needed, mut count) = (0u32, 0u32);
        // SAFETY: the buffer pointer and its byte length describe one live
        // allocation; the out-parameters are valid for the call.
        let ok = unsafe {
            EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut needed,
                &mut count,
                &mut resume,
                std::ptr::null(),
            )
        };
        let more = ok == 0 && unsafe { GetLastError() } == ERROR_MORE_DATA;
        if ok == 0 && !more {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: on success or ERROR_MORE_DATA the buffer starts with
        // `count` records whose strings point into the same buffer, which
        // isn't touched again until they've been copied out.
        let records = unsafe {
            std::slice::from_raw_parts(
                buffer.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(),
                count as usize,
            )
        };
        for record in records {
            if services.len() == limit {
                return Err(std::io::Error::other("service inventory limit reached"));
            }
            let image_path = unsafe { service_binary_path(scm.0, record.lpServiceName) };
            command_bytes = command_bytes.saturating_add(image_path.len());
            if limit != usize::MAX && command_bytes > 8 * 1024 * 1024 {
                return Err(std::io::Error::other(
                    "service command inventory limit reached",
                ));
            }
            services.push(ServiceInfo {
                name: unsafe { wide_string(record.lpServiceName) },
                state: service_state_name(record.ServiceStatusProcess.dwCurrentState).to_string(),
                image_path,
            });
        }
        if !more {
            return Ok(services);
        }
        if count == 0 {
            // Not even one record fitted: grow to what the API asked for.
            buffer = vec![0; (needed as usize).div_ceil(8) + 1];
        }
    }
}

/// The service's configured command line, or empty when it can't be read
/// (as the CIM path reports a service whose `PathName` it can't see).
///
/// # Safety
/// `scm` is an open manager handle and `name` a NUL-terminated string.
#[cfg(windows)]
unsafe fn service_binary_path(
    scm: windows_sys::Win32::System::Services::SC_HANDLE,
    name: *const u16,
) -> String {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenServiceW, QueryServiceConfigW, QUERY_SERVICE_CONFIGW,
        SERVICE_QUERY_CONFIG,
    };
    let service = OpenServiceW(scm, name, SERVICE_QUERY_CONFIG);
    if service.is_null() {
        return String::new();
    }
    let mut needed = 0u32;
    QueryServiceConfigW(service, std::ptr::null_mut(), 0, &mut needed);
    let mut buffer: Vec<u64> = vec![0; (needed as usize).div_ceil(8) + 1];
    let config = buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    let path = if needed > 0
        && QueryServiceConfigW(service, config, (buffer.len() * 8) as u32, &mut needed) != 0
    {
        wide_string((*config).lpBinaryPathName)
    } else {
        String::new()
    };
    CloseServiceHandle(service);
    path
}

/// One service's `dwCurrentState` (1 stopped … 4 running, as `SERVICE_*`)
/// from the service control manager. Not `sc query`: its field labels come
/// from `sc.exe.mui` and are translated with the Windows display language,
/// so a parsed `STATE` line isn't there on every machine.
#[cfg(windows)]
pub fn service_current_state(name: &str) -> std::io::Result<u32> {
    service_state_and_pid(name).map(|(state, _)| state)
}

#[cfg(windows)]
pub(crate) fn service_state_and_pid(name: &str) -> std::io::Result<(u32, u32)> {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
        SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
    };
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: null machine and database names mean the local active database.
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `scm` is open and `wide` is NUL-terminated.
    let service = unsafe { OpenServiceW(scm, wide.as_ptr(), SERVICE_QUERY_STATUS) };
    if service.is_null() {
        let e = std::io::Error::last_os_error();
        unsafe { CloseServiceHandle(scm) };
        return Err(e);
    }
    // SAFETY: zeroed is a valid SERVICE_STATUS_PROCESS (plain integers).
    let mut status: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
    let mut needed = 0u32;
    // SAFETY: the buffer is one SERVICE_STATUS_PROCESS and its size is passed.
    let ok = unsafe {
        QueryServiceStatusEx(
            service,
            SC_STATUS_PROCESS_INFO,
            (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    };
    let result = if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok((status.dwCurrentState, status.dwProcessId))
    };
    unsafe {
        CloseServiceHandle(service);
        CloseServiceHandle(scm);
    }
    result
}

#[cfg(not(windows))]
pub fn service_current_state(_name: &str) -> std::io::Result<u32> {
    Err(std::io::Error::other(
        "Windows services are only available on Windows",
    ))
}

#[cfg(not(windows))]
pub(crate) fn service_state_and_pid(_name: &str) -> std::io::Result<(u32, u32)> {
    Err(std::io::Error::other(
        "Windows services are only available on Windows",
    ))
}

/// One service's configured command line from the service control manager
/// (Unicode, untranslated), or an error when the service can't be opened.
#[cfg(windows)]
pub fn service_image_path(name: &str) -> std::io::Result<String> {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, SC_MANAGER_CONNECT,
    };
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: null machine and database names mean the local active database.
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `scm` is open and `wide` is NUL-terminated.
    let path = unsafe { service_binary_path(scm, wide.as_ptr()) };
    unsafe { CloseServiceHandle(scm) };
    if path.trim().is_empty() {
        return Err(std::io::Error::other(format!(
            "couldn't read the command line of the {name} service"
        )));
    }
    Ok(path)
}

#[cfg(not(windows))]
pub fn service_image_path(_name: &str) -> std::io::Result<String> {
    Err(std::io::Error::other(
        "Windows services are only available on Windows",
    ))
}

/// # Safety
/// `p` is null or a NUL-terminated UTF-16 string.
#[cfg(windows)]
unsafe fn wide_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let len = (0..).take_while(|&i| *p.add(i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

#[cfg(not(windows))]
pub(crate) fn list_services_via_scm() -> std::io::Result<Vec<ServiceInfo>> {
    Err(std::io::Error::other(
        "Windows services are only available on Windows",
    ))
}

#[cfg(not(windows))]
pub(crate) fn list_services_via_scm_bounded(_: usize) -> std::io::Result<Vec<ServiceInfo>> {
    list_services_via_scm()
}

fn xampp_root_from_image_path(image_path: &str) -> Option<PathBuf> {
    // ASCII lowercasing keeps byte offsets valid for slicing the original.
    let lower = image_path.to_ascii_lowercase();
    [
        "\\apache\\bin\\httpd.exe",
        "\\mysql\\bin\\mysqld.exe",
        "\\mysql\\bin\\mariadbd.exe",
    ]
    .iter()
    .filter_map(|suffix| lower.find(suffix))
    .min()
    .and_then(|i| {
        let root = image_path[..i].trim().trim_start_matches('"');
        // A drive letter or UNC share, then at least one folder.
        let b = root.as_bytes();
        let rooted = (b.len() > 3 && b[1] == b':' && b[2] == b'\\') || root.starts_with("\\\\");
        rooted.then(|| PathBuf::from(root))
    })
}

/// Lists user databases via local mysql client. Requires reachable server and credentials.
pub fn list_databases(root: &Path) -> Result<Vec<String>> {
    let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
    list_databases_with_password(root, password.as_deref())
}

/// `list_databases` with an explicit root password (None = no password).
pub fn list_databases_with_password(root: &Path, password: Option<&str>) -> Result<Vec<String>> {
    Ok(list_server_databases_with_password(root, password)?
        .into_iter()
        .filter(|s| !is_system_database(s))
        .collect())
}

/// Every database a backup must hold: all the server lists except the ones
/// it rebuilds itself (`information_schema`, `performance_schema`, `sys`).
/// `mysql` (accounts and grants), `phpmyadmin` and `test` are included.
pub fn list_backup_databases_with_password(
    root: &Path,
    password: Option<&str>,
) -> Result<Vec<String>> {
    backup_databases_from(list_server_databases_with_password(root, password)?)
}

/// A running server always has the `mysql` schema (accounts and grants). A
/// list without it is not the whole server, and a backup made from it would
/// claim completeness while holding no database data.
fn backup_databases_from(listed: Vec<String>) -> Result<Vec<String>> {
    if !listed.iter().any(|s| s.eq_ignore_ascii_case("mysql")) {
        return Err(MigrateError::GateBlocked(
            "the database server didn't list its `mysql` schema (accounts and grants), so the list of databases \
             to back up can't be trusted; nothing was backed up"
                .into(),
        ));
    }
    Ok(listed
        .into_iter()
        .filter(|s| {
            !["information_schema", "performance_schema", "sys"]
                .contains(&s.to_ascii_lowercase().as_str())
        })
        .collect())
}

fn list_server_databases_with_password(root: &Path, password: Option<&str>) -> Result<Vec<String>> {
    let mysql = root.join("mysql").join("bin").join("mysql.exe");
    if !mysql.is_file() {
        // No MariaDB in this install at all: genuinely no databases. A
        // MariaDB folder without its client (quarantined, or a broken
        // earlier swap) is not "no databases": its data would go unexported.
        if root.join("mysql").exists() {
            return Err(MigrateError::ToolMissing(format!(
                "{} (the MariaDB folder is there, so its databases can't be listed)",
                mysql.display()
            )));
        }
        return Ok(Vec::new());
    }

    let mut cmd = crate::platform::command(&mysql);
    let _client_defaults = crate::production_endpoints::configure_client(&mut cmd, root, password)?;
    cmd.args([
        "--connect-timeout=10",
        "-N",
        "-B",
        // Names come back as UTF-8, not in the console's code page.
        "--default-character-set=utf8mb4",
        "-e",
        "SHOW DATABASES;",
    ]);

    let output = crate::platform::output_with_timeout(&mut cmd, crate::platform::PROBE_TIMEOUT)
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        crate::production_endpoints::maybe_log_mysql_client_failure(&cmd, &stdout, &stderr);
        let invocation = crate::production_endpoints::mysql_client_invocation_redacted(&cmd);
        return Err(MigrateError::Other(format!(
            "SHOW DATABASES failed: {stderr} (command: {invocation}; set XAMPP_TOOLBOX_MYSQL_DEBUG=1 and retry to append details to %TEMP%\\xampp-toolbox-mysql-client.log)"
        )));
    }

    // Strict UTF-8 and untrimmed: a garbled or shortened name would be
    // exported under the wrong name, or not at all.
    let stdout = String::from_utf8(output.stdout).map_err(|_| {
        MigrateError::Other(
            "SHOW DATABASES returned names that aren't UTF-8; nothing was backed up".into(),
        )
    })?;
    let dbs = stdout
        .lines()
        .map(|s| s.trim_end_matches('\r'))
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    Ok(dbs)
}

fn is_system_database(name: &str) -> bool {
    let system = [
        "information_schema",
        "mysql",
        "performance_schema",
        "phpmyadmin",
        "test",
        "sys",
    ];
    system.contains(&name.to_ascii_lowercase().as_str())
}

const WP_SCAN_SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "vendor",
    "dist",
    "build",
    ".next",
    ".cache",
];

/// Recursive, cycle-safe walk collecting every `wp-config.php` path under
/// `htdocs` — shared by `scan_wordpress_sites` below (site folders, for
/// audit/plan's lightweight count) and `wordpress::scan_wordpress_sites`
/// (full per-site inspection, for `wordpress scan`/rollout), so the two no
/// longer disagree about which installs exist just because one walked only
/// htdocs's immediate children (see docs/archive/AUDIT.md finding D). A directory
/// symlink/junction loop can't make this run forever: `visited` tracks
/// canonicalized directories already queued.
pub fn find_wp_config_paths(htdocs: &Path) -> (Vec<PathBuf>, Vec<String>) {
    if !htdocs.is_dir() {
        return (Vec::new(), Vec::new());
    }
    let mut pending = vec![htdocs.to_path_buf()];
    let mut visited: std::collections::HashSet<PathBuf> =
        std::fs::canonicalize(htdocs).into_iter().collect();
    let mut configs = Vec::new();
    let mut scan_errors = Vec::new();

    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) => {
                scan_errors.push(format!("{}: {}", dir.display(), e));
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if WP_SCAN_SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                if let Ok(canon) = std::fs::canonicalize(&path) {
                    if !visited.insert(canon) {
                        continue;
                    }
                }
                pending.push(path);
            } else if entry.file_name() == "wp-config.php" {
                configs.push(path);
            }
        }
    }
    configs.sort();
    (configs, scan_errors)
}

/// Site folders (the directory directly containing `wp-config.php`) found
/// anywhere under `htdocs`, recursively. Used by `audit`/`plan` for a
/// lightweight site count — for the full per-site database/readiness
/// inspection used by the `wordpress scan` command and rollout, see
/// `wordpress::scan_wordpress_sites`.
pub fn scan_wordpress_sites(htdocs: &Path) -> Vec<PathBuf> {
    let (configs, _scan_errors) = find_wp_config_paths(htdocs);
    let mut sites: Vec<PathBuf> = configs
        .into_iter()
        .filter_map(|config| config.parent().map(|p| p.to_path_buf()))
        .collect();
    sites.sort();
    sites.dedup();
    sites
}

/// Path from `htdocs` to the WordPress root (directory containing `wp-config.php`)
/// for the install whose top-level folder name is `top_folder` (e.g. `eventsite/public`
/// when `wp-config.php` lives under `htdocs/eventsite/public/`). When several installs
/// share the same top folder, picks the shallowest `wp-config.php`, matching catalog sync.
pub fn wp_site_root_relative(htdocs: &Path, top_folder: &str) -> Option<PathBuf> {
    if !htdocs.is_dir() {
        return None;
    }
    let (configs, _) = find_wp_config_paths(htdocs);
    let mut best: Option<(usize, PathBuf)> = None;
    for config in configs {
        let relative = config.strip_prefix(htdocs).ok()?;
        let rel_str = relative.to_string_lossy().replace('\\', "/");
        let top = rel_str.split('/').next().unwrap_or("");
        if top != top_folder {
            continue;
        }
        let depth = rel_str.split('/').count();
        let root = relative.parent()?;
        if best.as_ref().map(|(d, _)| depth < *d).unwrap_or(true) {
            best = Some((depth, root.to_path_buf()));
        }
    }
    best.map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audit L12: the root is derived from the program path at any depth.
    #[test]
    fn root_is_derived_from_a_service_path_at_any_depth() {
        let root = |p: &str| xampp_root_from_image_path(p);
        assert_eq!(
            root(r#""C:\xampp\apache\bin\httpd.exe" -k runservice"#),
            Some(PathBuf::from(r"C:\xampp"))
        );
        assert_eq!(
            root(r#""D:\Dev\Tools\My Stack\mysql\bin\mysqld.exe" --defaults-file=x"#),
            Some(PathBuf::from(r"D:\Dev\Tools\My Stack"))
        );
        assert_eq!(
            root(r"D:\a\b\c\d\apache\bin\HTTPD.EXE -k runservice"),
            Some(PathBuf::from(r"D:\a\b\c\d"))
        );
        assert_eq!(root(r"C:\Windows\System32\svchost.exe -k x"), None);
        assert_eq!(root(r"\apache\bin\httpd.exe"), None);
    }

    /// Audit L11: a sibling folder sharing the root's prefix is not part of it.
    #[test]
    fn service_listing_ignores_sibling_folders() {
        let svc = |p: &str| ServiceInfo {
            name: "s".into(),
            state: "Running".into(),
            image_path: p.into(),
        };
        let root = Path::new(r"C:\xampp");
        assert!(crate::services::service_runs_from(
            &svc(r#""C:\xampp\mysql\bin\mysqld.exe" --x"#),
            root
        ));
        assert!(!crate::services::service_runs_from(
            &svc(r#""C:\xampp-old\mysql\bin\mysqld.exe" --x"#),
            root
        ));
    }

    /// Audit 2026-11-06: an empty or partial listing must not become a
    /// "complete" backup holding no database data.
    #[test]
    fn a_backup_listing_without_the_mysql_schema_is_refused() {
        assert!(backup_databases_from(Vec::new()).is_err());
        assert!(backup_databases_from(vec!["shop".into()]).is_err());
        assert_eq!(
            backup_databases_from(vec![
                "information_schema".into(),
                "MySQL".into(),
                "shop".into(),
                "sys".into()
            ])
            .unwrap(),
            ["MySQL", "shop"]
        );
    }

    #[test]
    fn a_mariadb_folder_without_its_client_is_an_error_not_an_empty_list() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("xampp-toolbox-no-client-{nanos}"));
        std::fs::create_dir_all(&root).unwrap();
        assert!(
            list_server_databases_with_password(&root, None)
                .unwrap()
                .is_empty(),
            "no MariaDB at all: no databases"
        );
        std::fs::create_dir_all(root.join("mysql").join("data").join("shop")).unwrap();
        let err = list_server_databases_with_password(&root, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("mysql.exe"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn system_database_filter_excludes_sys_case_insensitively() {
        for name in [
            "sys",
            "SYS",
            "mysql",
            "information_schema",
            "performance_schema",
            "phpmyadmin",
            "test",
        ] {
            assert!(is_system_database(name));
        }
        for name in ["wordpress", "system", "my_sys"] {
            assert!(!is_system_database(name));
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-toolbox-test-wpscan-{tag}-{nanos}"))
    }

    #[test]
    fn scan_wordpress_sites_finds_nested_installs_not_just_immediate_children() {
        // Regression test for docs/archive/AUDIT.md finding D: this used to only
        // check htdocs's immediate children, so a site nested a level
        // deeper (a common layout: htdocs/clients/acme/wp-config.php)
        // would never show up in audit/plan's count, even though the
        // recursive `wordpress scan` command found it fine.
        let htdocs = temp_dir("nested").join("htdocs");
        std::fs::create_dir_all(htdocs.join("top-level-site")).unwrap();
        std::fs::write(htdocs.join("top-level-site").join("wp-config.php"), "").unwrap();
        std::fs::create_dir_all(htdocs.join("clients").join("acme")).unwrap();
        std::fs::write(
            htdocs.join("clients").join("acme").join("wp-config.php"),
            "",
        )
        .unwrap();

        let sites = scan_wordpress_sites(&htdocs);
        assert_eq!(sites.len(), 2, "{sites:?}");
        assert!(sites.iter().any(|p| p.ends_with("top-level-site")));
        assert!(sites.iter().any(|p| p.ends_with("acme")));

        let _ = std::fs::remove_dir_all(htdocs.parent().unwrap());
    }

    #[test]
    fn scan_wordpress_sites_empty_for_missing_htdocs() {
        let htdocs = temp_dir("missing").join("htdocs");
        assert!(scan_wordpress_sites(&htdocs).is_empty());
    }

    #[test]
    fn wp_site_root_relative_finds_nested_wp_config() {
        let htdocs = temp_dir("wp-root-rel").join("htdocs");
        std::fs::create_dir_all(htdocs.join("eventsite/public")).unwrap();
        std::fs::write(htdocs.join("eventsite/public/wp-config.php"), "").unwrap();

        assert_eq!(
            wp_site_root_relative(&htdocs, "eventsite").unwrap(),
            PathBuf::from("eventsite/public")
        );
        assert!(wp_site_root_relative(&htdocs, "missing").is_none());

        let _ = std::fs::remove_dir_all(htdocs.parent().unwrap());
    }

    #[test]
    fn parses_array_shaped_cim_output() {
        let json = r#"[{"Name":"Apache2.4","State":"Running","PathName":"\"C:\\xampp\\apache\\bin\\httpd.exe\" -k runservice"},{"Name":"mysql","State":"Stopped","PathName":"\"C:\\xampp\\mysql\\bin\\mysqld.exe\" --defaults-file=x"}]"#;
        let services = parse_cim_services_json(json).unwrap();
        assert_eq!(services.len(), 2);
        assert_eq!(services[0].name, "Apache2.4");
        assert_eq!(services[0].state, "Running");
        assert!(services[1].image_path.contains("mysqld.exe"));
    }

    #[test]
    fn parses_single_object_cim_output_as_one_element() {
        // ConvertTo-Json collapses a single pipeline result to a bare
        // object instead of a one-element array.
        let json = r#"{"Name":"Spooler","State":"Running","PathName":"C:\\Windows\\System32\\spoolsv.exe"}"#;
        let services = parse_cim_services_json(json).unwrap();
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].name, "Spooler");
    }

    #[test]
    fn empty_output_is_an_error_not_an_empty_list() {
        // Distinguishes "PowerShell produced nothing" (fall back to the
        // slow path) from "there are genuinely zero services" (never
        // actually happens on Windows, but this keeps the two cases from
        // being silently conflated).
        assert!(parse_cim_services_json("").is_err());
        assert!(parse_cim_services_json("   ").is_err());
    }

    #[test]
    fn service_manager_states_use_the_cim_names() {
        let names: Vec<_> = (1..=7).map(service_state_name).collect();
        assert_eq!(
            names,
            [
                "Stopped",
                "Start Pending",
                "Stop Pending",
                "Running",
                "Continue Pending",
                "Pause Pending",
                "Paused"
            ]
        );
        assert_eq!(service_state_name(0), "Unknown");
    }

    /// Read-only: lists this machine's services both ways. The fallback must
    /// report the same command lines and comparable states, or a caller such
    /// as MariaDB's `is_running` would decide differently depending on which
    /// path happened to answer.
    #[cfg(windows)]
    #[test]
    fn the_service_manager_fallback_agrees_with_cim() {
        let native = list_services_via_scm().unwrap();
        let cim = list_services_via_cim().unwrap();
        let by_name: std::collections::HashMap<_, _> = native
            .iter()
            .map(|s| (s.name.to_ascii_lowercase(), s))
            .collect();
        let mut compared = 0;
        for c in &cim {
            // CIM hides some protected services' command lines from a
            // non-administrator (LSM, for one); the manager still gives them.
            if let Some(n) = by_name
                .get(&c.name.to_ascii_lowercase())
                .filter(|_| !c.image_path.is_empty())
            {
                assert_eq!(n.image_path, c.image_path, "command line of {}", c.name);
                compared += 1;
            }
        }
        assert!(compared > 20, "only {compared} services in both lists");
        // The Task Scheduler always runs, and the state compares the way
        // `ServiceMariaDb::is_running` compares it.
        assert!(by_name["schedule"].state.eq_ignore_ascii_case("running"));
    }

    #[test]
    fn garbage_output_is_an_error() {
        assert!(parse_cim_services_json("not json").is_err());
    }

    #[test]
    fn missing_fields_default_to_empty_strings_rather_than_failing() {
        let json = r#"[{"Name":"Weird","State":null}]"#;
        let services = parse_cim_services_json(json).unwrap();
        assert_eq!(services[0].name, "Weird");
        assert_eq!(services[0].state, "");
        assert_eq!(services[0].image_path, "");
    }
}
