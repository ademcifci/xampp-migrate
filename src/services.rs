use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{MigrateError, Result};
use crate::manifest::WorkspaceLayout;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceBackupReport {
    pub created_at: chrono::DateTime<Utc>,
    pub backup_dir: PathBuf,
    pub services: Vec<ServiceBackupEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceBackupEntry {
    pub name: String,
    pub sc_qc_path: PathBuf,
    pub query_state_path: PathBuf,
    pub image_path: String,
}

const DEFAULT_SERVICES: &[&str] = &["Apache2.4", "mysql"];
const APACHE_MARKERS: &[&str] = &["httpd.exe", "\\apache\\"];
const MYSQL_MARKERS: &[&str] = &["mysqld.exe", "\\mysql\\"];

pub fn backup_services(work_root: &Path, service_names: &[String]) -> Result<ServiceBackupReport> {
    let names: Vec<String> = if service_names.is_empty() {
        DEFAULT_SERVICES.iter().map(|s| s.to_string()).collect()
    } else {
        service_names.to_vec()
    };

    for name in &names {
        if !is_safe_service_name(name) {
            return Err(MigrateError::Other(format!(
                "invalid service name '{name}' (path separators not allowed)"
            )));
        }
    }

    let backup_dir = WorkspaceLayout::new(work_root.to_path_buf())
        .work_root
        .join("service-backup");
    std::fs::create_dir_all(&backup_dir)?;

    let mut entries = Vec::new();
    for name in &names {
        let qc = backup_dir.join(format!("{name}-service.txt"));
        let state = backup_dir.join(format!("{name}-query.txt"));
        let qc_out = run_sc(&["qc", name])?;
        let q_out = run_sc(&["query", name])?;
        std::fs::write(&qc, &qc_out)?;
        std::fs::write(&state, &q_out)?;
        // The text files are a readable record only: `sc qc` labels are
        // translated with the Windows display language, so the command
        // line comes from the service control manager.
        let image = crate::discover::service_image_path(name)
            .unwrap_or_else(|_| extract_image_path(&qc_out));
        entries.push(ServiceBackupEntry {
            name: name.clone(),
            sc_qc_path: qc,
            query_state_path: state,
            image_path: image,
        });
    }

    let report = ServiceBackupReport {
        created_at: Utc::now(),
        backup_dir: backup_dir.clone(),
        services: entries,
    };
    std::fs::write(
        backup_dir.join("service-backup-manifest.json"),
        serde_json::to_string_pretty(&report)?,
    )?;
    Ok(report)
}

/// Rejects names that could escape `backup_dir` when joined into a file path
/// (e.g. `--service "../../elsewhere"`), or that `sc.exe` could otherwise
/// misparse as a flag rather than a positional service name. Mirrors
/// `backup::is_safe_db_name`.
fn is_safe_service_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['\\', '/'])
        && !name.contains("..")
        && !name.starts_with('-')
}

/// Finds the production Apache/MySQL service names by image path instead of
/// assuming the stock `Apache2.4`/`mysql` SCM names. Renamed services are
/// fine when they still run `httpd.exe` / `mysqld.exe` from this install.
/// Without Windows services (e.g. an unpacked zip) Install as services is the
/// route; XAMPP run from a USB stick is not supported. Silently
/// stopping/starting the wrong (or no) service is exactly the "cold snapshot
/// or promote while still active" risk this guards against.
/// Missing/ambiguous ownership fails closed; a stock name is never sufficient
/// authority to control a service. Reuses discovery,
/// which is
/// O(n) over every Windows service — noticeably slow on a busy machine, but
/// this runs once per wizard step, not in a hot loop.
pub fn resolve_production_services(production_root: &Path) -> Result<(String, String)> {
    let services = crate::discover::list_services_via_sc()?;
    resolve_services_from_list(&services, production_root)
}

/// Blocker text when Apache/MariaDB are not registered as Windows services for
/// this install (portable XAMPP, ambiguous duplicates, or `sc.exe` failure).
pub fn production_services_blocker(production_root: &Path) -> Option<String> {
    resolve_production_services(production_root)
        .err()
        .map(|e| e.to_string())
}

/// The production Apache service alone, for operations that leave MariaDB
/// running (the PHP-only update). Same ownership rules as
/// `resolve_production_services`.
pub fn resolve_production_apache_service(production_root: &Path) -> Result<String> {
    let services = crate::discover::list_services_via_sc()?;
    find_owned_service(&services, production_root, APACHE_EXE)
}

pub(crate) const APACHE_EXE: &str = "apache\\bin\\httpd.exe";
pub(crate) const MYSQLD_EXE: &str = "mysql\\bin\\mysqld.exe";

/// Pure matching logic split out from `resolve_production_services` so it's
/// testable without a real `sc.exe` call.
pub(crate) fn resolve_services_from_list(
    services: &[crate::discover::ServiceInfo],
    production_root: &Path,
) -> Result<(String, String)> {
    let apache = find_owned_service(services, production_root, APACHE_EXE)?;
    let mysql = find_owned_service(services, production_root, MYSQLD_EXE)?;
    Ok((apache, mysql))
}

/// Every service whose executable is `production_root/relative`.
pub(crate) fn owned_services<'a>(
    services: &'a [crate::discover::ServiceInfo],
    production_root: &Path,
    relative: &str,
) -> Result<Vec<&'a crate::discover::ServiceInfo>> {
    let expected = crate::safety_io::normalized(&production_root.join(relative))?;
    Ok(services
        .iter()
        .filter(|s| {
            service_executable(&s.image_path)
                .and_then(|p| crate::safety_io::normalized(&p).ok())
                .is_some_and(|p| p == expected)
        })
        .collect())
}

/// The one service whose executable is `production_root/relative`.
pub(crate) fn find_owned_service(
    services: &[crate::discover::ServiceInfo],
    production_root: &Path,
    relative: &str,
) -> Result<String> {
    let matches = owned_services(services, production_root, relative)?;
    let expected = crate::safety_io::normalized(&production_root.join(relative))?;
    match matches.len() {
        1 => Ok(matches[0].name.clone()),
        0 => Err(MigrateError::GateBlocked(not_registered_message(
            production_root,
            relative,
            &expected,
        ))),
        n => Err(MigrateError::GateBlocked(format!(
            "expected one verified service for {}, found {n} ambiguous registrations; fix duplicate \
             Windows services pointing at this install",
            expected.display()
        ))),
    }
}

/// What to tell the user when `relative`'s program has no service. The XAMPP
/// installer doesn't register services: they're added by ticking the Service
/// box in the XAMPP Control Panel, so say that rather than "reinstall".
fn not_registered_message(production_root: &Path, relative: &str, expected: &Path) -> String {
    let component = if relative == MYSQLD_EXE {
        "MySQL"
    } else {
        "Apache"
    };
    format!(
        "{component} isn't installed as a Windows service for {root} (no service runs {exe}). The XAMPP \
         installer doesn't do this by itself. Open the XAMPP Control Panel as administrator (right-click it, \
         Run as administrator), stop {component}, tick the box in the Service column next to {component}, \
         and start it again; do the same for the other one if it isn't ticked. Or let XAMPP Toolbox register them: Home, Install as services. Then run the checks again. \
         Portable XAMPP run from a USB stick isn't supported.",
        root = production_root.display(),
        exe = expected.display(),
    )
}

/// Windows services whose program is inside `root`. A real install has
/// them; a test instance never does.
pub fn services_running_from(root: &Path) -> Result<Vec<String>> {
    Ok(services_from_list(
        &crate::discover::list_services_via_sc()?,
        root,
    ))
}

fn services_from_list(services: &[crate::discover::ServiceInfo], root: &Path) -> Vec<String> {
    services
        .iter()
        .filter(|s| service_runs_from(s, root))
        .map(|s| s.name.clone())
        .collect()
}

/// True when the service's program is strictly under `root` (a sibling such
/// as `C:\xampp-old` is not).
pub(crate) fn service_runs_from(service: &crate::discover::ServiceInfo, root: &Path) -> bool {
    service_executable_lenient(&service.image_path)
        .is_some_and(|exe| path_is_strictly_under_root(&exe, root).unwrap_or(false))
}

/// For "does any service run from this folder": an unquoted path with
/// spaces (`D:\My Dev\xampp\mysql\bin\mysqld.exe --defaults-file=...`)
/// still names a program in that folder. Missing it would treat a real
/// install as a test instance, so this reads up to the first `.exe`.
pub(crate) fn service_executable_lenient(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    if command.starts_with('"') {
        return service_executable(command);
    }
    let end = command.to_ascii_lowercase().find(".exe")? + 4;
    Some(PathBuf::from(&command[..end]))
}

fn service_executable(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let executable = if let Some(quoted) = command.strip_prefix('"') {
        quoted.split_once('"')?.0
    } else {
        let end = command.to_ascii_lowercase().find(".exe")? + 4;
        if command[..end].chars().any(char::is_whitespace) {
            return None;
        }
        &command[..end]
    };
    Some(PathBuf::from(executable))
}

/// The services in `services` whose program is inside `root`, compared as
/// paths on a folder boundary ([`service_runs_from`]): a text match counted
/// `D:\xampp-old\apache\bin\httpd.exe` as under `D:\xampp` (pass 33 L1).
pub fn registrations_under_root(
    services: &[crate::discover::ServiceInfo],
    root: &Path,
) -> Vec<crate::discover::ServiceInfo> {
    services
        .iter()
        .filter(|s| service_runs_from(s, root))
        .cloned()
        .collect()
}

fn image_path_matches(image_path: &str, markers: &[&str]) -> bool {
    let p = image_path.to_lowercase();
    markers.iter().any(|m| p.contains(m))
}

/// True if `service-backup/service-backup-manifest.json` records backups
/// for services that *look like* Apache/MySQL — matched by their recorded
/// `image_path` (same markers `resolve_production_services` uses), not by
/// files literally named `Apache2.4-service.txt`/`mysql-service.txt`. A
/// renamed service (`XamppApache`, etc.) writes its
/// backup files under its own real name; the old filename check could
/// never recognize that as covering Apache/MySQL even when it did,
/// leaving the cutover gate stuck on REVIEW ("run backup-services") after
/// an operator already had run it.
pub fn service_backup_exists(work_root: &Path) -> bool {
    let manifest_path = work_root
        .join("service-backup")
        .join("service-backup-manifest.json");
    let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
        return false;
    };
    let Ok(report) = serde_json::from_str::<ServiceBackupReport>(&raw) else {
        return false;
    };
    report
        .services
        .iter()
        .any(|e| image_path_matches(&e.image_path, APACHE_MARKERS))
        && report
            .services
            .iter()
            .any(|e| image_path_matches(&e.image_path, MYSQL_MARKERS))
}

/// Asks the service manager to start (or stop) `name`. Already being in
/// that state is fine (1056 / 1062); anything else, such as a disabled
/// service (1058), is an error with sc.exe's own text, instead of only a
/// timeout minutes later.
pub(crate) fn request_service_state(name: &str, start: bool) -> Result<()> {
    let action = if start { "start" } else { "stop" };
    let output = crate::platform::output_with_timeout(
        crate::platform::command("sc.exe").args([action, name]),
        crate::platform::SHORT_TIMEOUT,
    )
    .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    service_request_result(
        name,
        start,
        output.status.code(),
        &String::from_utf8_lossy(&output.stdout),
    )
}

fn service_request_result(name: &str, start: bool, code: Option<i32>, text: &str) -> Result<()> {
    match code {
        Some(0) => Ok(()),
        Some(1056) if start => Ok(()),
        Some(1062) if !start => Ok(()),
        // Mid-transition (STOP_PENDING / START_PENDING): the wait decides.
        Some(1061) => Ok(()),
        Some(1058) => Err(MigrateError::GateBlocked(format!(
            "the {name} service is disabled, so Windows won't start it; enable it (services.msc) or start it another way"
        ))),
        code => Err(MigrateError::GateBlocked(format!(
            "Windows refused to {} {name} (sc.exe {}): {}",
            if start { "start" } else { "stop" },
            code.map(|c| c.to_string()).unwrap_or_else(|| "no exit code".into()),
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        ))),
    }
}

fn run_sc(args: &[&str]) -> Result<String> {
    let output = crate::platform::output_with_timeout(
        crate::platform::command("sc.exe").args(args),
        crate::platform::SHORT_TIMEOUT,
    )
    .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(MigrateError::Other(format!(
            "sc.exe {} failed: {}{}",
            args.join(" "),
            stdout,
            stderr
        )));
    }
    Ok(format!("{}{}", stdout, stderr))
}

fn extract_image_path(sc_qc: &str) -> String {
    for line in sc_qc.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("BINARY_PATH_NAME") {
            return rest.trim().trim_start_matches(':').trim().to_string();
        }
    }
    String::new()
}

/// True if `sc query` output reports the state we're waiting for. `sc.exe`'s
/// own exit code only reflects whether a stop/start request was accepted,
/// not whether the service actually got there, so callers must poll this
/// instead of trusting `Command::status()` alone.
#[cfg(windows)]
pub(crate) fn windows_args(command: &str) -> Result<Vec<String>> {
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
        return Err(MigrateError::GateBlocked(
            "The Windows command line could not be parsed.".into(),
        ));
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
pub(crate) fn windows_args(_: &str) -> Result<Vec<String>> {
    Err(MigrateError::GateBlocked(
        "Windows command inspection requires Windows.".into(),
    ))
}

#[cfg(test)]
fn state_matches(sc_query_output: &str, want_running: bool) -> bool {
    code_matches(sc_state_code(sc_query_output), want_running)
}

fn code_matches(code: Option<u32>, want_running: bool) -> bool {
    let target = if want_running {
        SERVICE_RUNNING
    } else {
        SERVICE_STOPPED
    };
    code == Some(target)
}

/// A service's current state code, from the service control manager. Not
/// from `sc query` text: its `STATE` label is translated with the Windows
/// display language (it lives in `sc.exe.mui`), so on many machines there's
/// no `STATE` line to read. The text is only a fallback for when the
/// manager can't be asked, and is read only where it's in English.
fn current_state(name: &str) -> Result<u32> {
    current_state_with(
        || crate::discover::service_current_state(name),
        || run_sc(&["query", name]),
        name,
    )
}

fn current_state_with(
    api: impl FnOnce() -> std::io::Result<u32>,
    sc_text: impl FnOnce() -> Result<String>,
    name: &str,
) -> Result<u32> {
    let api_error = match api() {
        Ok(code) => return Ok(code),
        Err(e) => e,
    };
    sc_text()
        .ok()
        .and_then(|out| sc_state_code(&out))
        .ok_or_else(|| {
            MigrateError::GateBlocked(format!(
                "couldn't read the state of the {name} service ({api_error})"
            ))
        })
}

// SCM `dwCurrentState` values, as `sc query` prints them in its STATE field.
const SERVICE_STOPPED: u32 = 1;
const SERVICE_START_PENDING: u32 = 2;
const SERVICE_STOP_PENDING: u32 = 3;
const SERVICE_RUNNING: u32 = 4;

/// The numeric code of the single `STATE : <n> <NAME>` line in `sc query`
/// output. Only that field counts: a service name that happens to contain
/// RUNNING, STOPPED or PENDING says nothing about the service's state. A
/// missing, unparseable or repeated STATE field gives None.
fn sc_state_code(sc_query_output: &str) -> Option<u32> {
    let mut codes = sc_query_output.lines().filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        if !key.trim().eq_ignore_ascii_case("STATE") {
            return None;
        }
        Some(value.split_whitespace().next()?.parse::<u32>().ok())
    });
    let code = codes.next()??;
    codes.next().is_none().then_some(code)
}

/// RUNNING or STOPPED now. Anything else (pending, paused, unreadable) is
/// an error: callers must not treat an unknown state as either.
pub fn service_running(name: &str) -> Result<bool> {
    running_from_code(current_state(name)?).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "service {name} is neither running nor stopped right now; wait for it to settle, then try again"
        ))
    })
}

#[cfg(test)]
fn service_running_from(sc_query_output: &str) -> Option<bool> {
    running_from_code(sc_state_code(sc_query_output)?)
}

fn running_from_code(code: u32) -> Option<bool> {
    match code {
        SERVICE_RUNNING => Some(true),
        SERVICE_STOPPED => Some(false),
        _ => None,
    }
}

/// The service is still on its way to the state `code_matches` waits for.
#[cfg(test)]
fn state_pending(sc_query_output: &str, want_running: bool) -> bool {
    code_pending(sc_state_code(sc_query_output), want_running)
}

fn code_pending(code: Option<u32>, want_running: bool) -> bool {
    let pending = if want_running {
        SERVICE_START_PENDING
    } else {
        SERVICE_STOP_PENDING
    };
    code == Some(pending)
}

/// Runs a PowerShell script with a hard timeout (a stalled WMI repository
/// must not hang the UI) that also honours job cancellation.
pub(crate) fn powershell_output(script: &str) -> std::io::Result<std::process::Output> {
    crate::platform::output_with_timeout(
        &mut crate::platform::powershell(script),
        crate::platform::PROBE_TIMEOUT,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MysqldProcess {
    pub pid: u32,
    pub executable_path: String,
}

/// `PID<TAB>path` of every MariaDB server process, under either program
/// name. Shared so the process gates can't drift apart again (pass 34 L2).
const MARIADB_PROCESS_QUERY: &str = "Get-CimInstance Win32_Process -Filter \"Name='mysqld.exe' OR Name='mariadbd.exe'\" | ForEach-Object { Write-Output (\"{0}`t{1}\" -f $_.ProcessId, $_.ExecutablePath) }";

/// Running MariaDB servers (`mysqld.exe`, or `mariadbd.exe` as MariaDB
/// 10.5+ names it) with executable paths when Windows exposes them. Both
/// names, as in [`database_processes_under`] and discovery (pass 34 L2).
pub fn list_mariadb_processes() -> Result<Vec<MysqldProcess>> {
    let out = powershell_output(MARIADB_PROCESS_QUERY)
        .map_err(|e| MigrateError::Other(format!(
            "could not verify whether MariaDB (mysqld.exe or mariadbd.exe) is still running (failed to run PowerShell: {e}); \
             stop MariaDB manually and retry"
        )))?;
    if !out.status.success() {
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(MigrateError::Other(format!(
            "could not verify whether MariaDB (mysqld.exe or mariadbd.exe) is still running (PowerShell failed: {detail}); \
             stop MariaDB manually and retry, or fix PowerShell execution"
        )));
    }
    let mut processes = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (pid_s, path) = line
            .split_once('\t')
            .map(|(a, b)| (a.trim(), b.trim()))
            .unwrap_or((line, ""));
        if let Ok(pid) = pid_s.parse::<u32>() {
            processes.push(MysqldProcess {
                pid,
                executable_path: path.to_string(),
            });
        }
    }
    Ok(processes)
}

fn executable_under_root(executable: &str, root: &Path) -> bool {
    let trimmed = executable.trim_matches('"');
    let exe = Path::new(trimmed);
    path_is_strictly_under_root(exe, root).unwrap_or(false)
}

/// True when `child` is `root` or a path under it (normalized; not substring).
pub(crate) fn path_is_strictly_under_root(child: &Path, root: &Path) -> Result<bool> {
    let child = crate::safety_io::normalized(child)?;
    let root = crate::safety_io::normalized(root)?;
    Ok(child.starts_with(root))
}

/// (PID, executable) of every process whose executable is under `root`.
pub fn processes_under(root: &Path) -> Result<Vec<(u32, String)>> {
    let out = powershell_output(
        "Get-CimInstance Win32_Process | ForEach-Object { Write-Output (\"{0}`t{1}\" -f $_.ProcessId, $_.ExecutablePath) }",
    )
        .map_err(|e| MigrateError::Other(format!("could not list running processes (failed to run PowerShell: {e})")))?;
    if !out.status.success() {
        return Err(MigrateError::Other(
            "could not list running processes (PowerShell failed)".into(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.trim().split_once('\t'))
        .filter_map(|(pid, path)| Some((pid.trim().parse().ok()?, path.trim().to_owned())))
        // A mangled path (an OEM code page in place of UTF-8) can't be ruled
        // out; an empty one is a protected system process, as before.
        .filter(|(_, path)| {
            !path.is_empty() && (path_mangled(path) || executable_under_root(path, root))
        })
        .collect())
}

/// A path that came back through the wrong code page: `?` (and U+FFFD)
/// never occur in a real Windows path.
pub(crate) fn path_mangled(path: &str) -> bool {
    path.contains('?') || path.contains('\u{FFFD}')
}

/// Can't be classified: Windows hid it, or it came back mangled.
pub(crate) fn path_unreadable(path: &str) -> bool {
    path.trim().is_empty() || path_mangled(path)
}

/// PIDs of `mysqld.exe` / `mariadbd.exe` processes that may belong to
/// `root`: their executable is under it, or its path can't be read (so it
/// can't be ruled out). Servers of other installs, other products or this
/// app's own copies elsewhere don't count.
///
/// Without administrator rights Windows hides a service process's path. A
/// running service's PID and configured program are still readable, so a
/// hidden process that is a service with one unambiguous program elsewhere is
/// ruled out; one that isn't a service, or whose program can't be read
/// unambiguously, still counts.
pub fn database_processes_under(root: &Path) -> Result<Vec<u32>> {
    let out = powershell_output(&format!(
        "$ErrorActionPreference='Stop'; {MARIADB_PROCESS_QUERY}"
    ))
    .map_err(|e| {
        MigrateError::Other(format!(
            "could not list MariaDB processes (failed to run PowerShell: {e})"
        ))
    })?;
    if !out.status.success() {
        return Err(MigrateError::Other(
            "could not list MariaDB processes (PowerShell failed)".into(),
        ));
    }
    let listing = String::from_utf8_lossy(&out.stdout).into_owned();
    let hidden = listing.lines().any(|line| {
        line.trim()
            .split_once('\t')
            .is_none_or(|(_, path)| path_unreadable(path))
    });
    // Only needed when a path was hidden; failing to list services leaves
    // those processes counted.
    let services = if hidden {
        powershell_output(
            "$ErrorActionPreference='Stop'; Get-CimInstance Win32_Service -Filter \"ProcessId > 0\" | ForEach-Object { Write-Output (\"{0}`t{1}\" -f $_.ProcessId, $_.PathName) }",
        )
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
    } else {
        String::new()
    };
    Ok(database_pids_under(&listing, root, &services))
}

/// `listing` and `services` are `PID<TAB>path` lines: processes, and the
/// configured command line of each running service.
fn database_pids_under(listing: &str, root: &Path, services: &str) -> Vec<u32> {
    let mut service_commands: std::collections::HashMap<u32, Vec<&str>> =
        std::collections::HashMap::new();
    for (pid, command) in services.lines().filter_map(|l| l.trim().split_once('\t')) {
        if let Ok(pid) = pid.trim().parse::<u32>() {
            service_commands
                .entry(pid)
                .or_default()
                .push(command.trim());
        }
    }
    // A shared service host lists several commands under one PID; only one
    // unambiguous program outside `root` rules the process out.
    let outside = |exe: Option<PathBuf>| {
        exe.is_some_and(|exe| !path_is_strictly_under_root(&exe, root).unwrap_or(true))
    };
    let ruled_out = |pid: u32| {
        service_commands.get(&pid).is_some_and(|commands| {
            commands.len() == 1
                && outside(service_executable(commands[0]))
                && outside(service_executable_lenient(commands[0]))
        })
    };
    listing
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (pid, path) = line.split_once('\t').unwrap_or((line, ""));
            let pid = pid.trim().parse().ok()?;
            let path = path.trim();
            if path_unreadable(path) {
                return (!ruled_out(pid)).then_some(pid);
            }
            executable_under_root(path, root).then_some(pid)
        })
        .collect()
}

fn tree_block_message(production_root: &Path, processes: &[(u32, String)]) -> Option<String> {
    if processes.is_empty() {
        return None;
    }
    let listed: Vec<String> = processes
        .iter()
        .map(|(pid, path)| {
            let name = Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            format!("{name} (PID {pid})")
        })
        .collect();
    Some(format!(
        "programs are running from {}: {}. Close them (the XAMPP Control Panel, Mercury, FileZilla, \
         a PHP or MySQL console) before upgrading; Windows won't let the folder be moved while they run",
        production_root.display(),
        listed.join(", ")
    ))
}

/// Programs running from the production folder that would block the
/// promote's rename. `services_running` leaves out only the programs owned
/// by verified RUNNING services. Standalone or pending servers block. Fails closed
/// when processes can't be listed.
pub fn production_tree_block_reason(
    production_root: &Path,
    services_running: bool,
) -> Option<String> {
    let processes = match processes_under(production_root) {
        Ok(p) => p,
        Err(e) => return Some(e.to_string()),
    };
    let blocking = if services_running {
        let services = match crate::discover::list_services_via_sc() {
            Ok(services) => services,
            Err(e) => return Some(e.to_string()),
        };
        match programs_not_stopped_by_services(production_root, &processes, &services) {
            Ok(blocking) => blocking,
            Err(e) => return Some(e.to_string()),
        }
    } else {
        processes
    };
    tree_block_message(production_root, &blocking)
}

fn programs_not_stopped_by_services(
    root: &Path,
    processes: &[(u32, String)],
    services: &[crate::discover::ServiceInfo],
) -> Result<Vec<(u32, String)>> {
    let names = resolve_services_from_list(services, root)?;
    let mut allowed = Vec::new();
    for (name, executable) in [(&names.0, APACHE_EXE), (&names.1, MYSQLD_EXE)] {
        let service = services
            .iter()
            .find(|service| &service.name == name)
            .ok_or_else(|| {
                MigrateError::GateBlocked(
                    "a verified production service disappeared; nothing was stopped".into(),
                )
            })?;
        match service.state.to_ascii_lowercase().as_str() {
            "running" => allowed.push(crate::safety_io::normalized(&root.join(executable))?),
            "stopped" => {},
            state => return Err(MigrateError::GateBlocked(format!("production service {} is {state}; wait for RUNNING or STOPPED before upgrading; nothing was stopped", service.name))),
        }
    }
    Ok(processes
        .iter()
        .filter(|(_, executable)| {
            crate::safety_io::normalized(Path::new(executable.trim_matches('"')))
                .map_or(true, |path| !allowed.contains(&path))
        })
        .cloned()
        .collect())
}

pub(crate) fn require_apache_running(root: &Path) -> Result<()> {
    let services = crate::discover::list_services_via_sc()?;
    let name = find_owned_service(&services, root, APACHE_EXE)?;
    if !services
        .iter()
        .any(|service| service.name == name && service.state.eq_ignore_ascii_case("running"))
    {
        return Err(MigrateError::GateBlocked(format!("the registered Apache service {name} is not RUNNING. Stop any Apache started outside that service, then start the registered service before switching PHP; nothing was stopped")));
    }
    Ok(())
}

pub(crate) fn component_program_block_reason(
    directory: &Path,
    allowed: &[PathBuf],
) -> Option<String> {
    let programs = match processes_under(directory) {
        Ok(programs) => programs,
        Err(e) => return Some(e.to_string()),
    };
    let allowed: Result<Vec<_>> = allowed
        .iter()
        .map(|path| crate::safety_io::normalized(path).map_err(Into::into))
        .collect();
    let allowed = match allowed {
        Ok(paths) => paths,
        Err(e) => return Some(e.to_string()),
    };
    let blocking: Vec<_> = programs
        .into_iter()
        .filter(|(_, executable)| {
            crate::safety_io::normalized(Path::new(executable.trim_matches('"')))
                .map_or(true, |path| !allowed.contains(&path))
        })
        .collect();
    tree_block_message(directory, &blocking)
}

pub(crate) fn cutover_pre_stop_database_block_reason(
    work: &Path,
    production: &Path,
) -> Option<String> {
    let processes = match list_mariadb_processes() {
        Ok(processes) => processes,
        Err(e) => return Some(e.to_string()),
    };
    let other: Vec<_> = processes
        .into_iter()
        .filter(|process| !executable_under_root(&process.executable_path, production))
        .collect();
    cutover_block_from(&other, work, production)
}

/// When set, a cold snapshot or promote must not proceed. Fails closed when
/// processes can't be listed or a path can't be classified.
pub fn cutover_mysqld_block_reason(work_root: &Path, production_root: &Path) -> Option<String> {
    let processes = match list_mariadb_processes() {
        Ok(p) => p,
        Err(e) => return Some(e.to_string()),
    };
    cutover_block_from(&processes, work_root, production_root)
}

fn cutover_block_from(
    processes: &[MysqldProcess],
    work_root: &Path,
    production_root: &Path,
) -> Option<String> {
    for p in processes {
        if executable_under_root(&p.executable_path, production_root) {
            return Some(format!(
                "production MariaDB is still running (PID {}, {})",
                p.pid, p.executable_path
            ));
        }
    }
    for p in processes {
        if executable_under_root(&p.executable_path, work_root) {
            return Some(format!(
                "the isolated test MariaDB under the work folder is still running (PID {})",
                p.pid
            ));
        }
    }
    for p in processes {
        if path_unreadable(&p.executable_path) {
            return Some(format!(
                "a MariaDB server (mysqld.exe or mariadbd.exe) is still running (PID {}) but its path \
                 could not be read; stop every MariaDB server before continuing",
                p.pid
            ));
        }
    }
    None
}

/// Before a rollback's renames. Only a MariaDB server running from the
/// install or from the old install being put back can hold their files, so
/// unlike the cold copy and the promote, an unrelated MariaDB elsewhere (or
/// the work folder's test copy) doesn't stop an emergency rollback. Fails
/// closed when processes can't be listed or a path can't be read.
pub fn rollback_mysqld_block_reason(
    production_root: &Path,
    rollback_root: &Path,
) -> Option<String> {
    match list_mariadb_processes() {
        Ok(processes) => rollback_block_from(&processes, production_root, rollback_root),
        Err(e) => Some(e.to_string()),
    }
}

fn rollback_block_from(
    processes: &[MysqldProcess],
    production_root: &Path,
    rollback_root: &Path,
) -> Option<String> {
    processes.iter().find_map(|p| {
        if path_unreadable(&p.executable_path) {
            Some(format!(
                "a MariaDB server (mysqld.exe or mariadbd.exe) is still running (PID {}) but its path \
                 could not be read; stop it before rolling back",
                p.pid
            ))
        } else if executable_under_root(&p.executable_path, production_root)
            || executable_under_root(&p.executable_path, rollback_root)
        {
            Some(format!(
                "MariaDB is still running from the install being rolled back (PID {}, {})",
                p.pid, p.executable_path
            ))
        } else {
            None
        }
    })
}

/// Production MariaDB Windows service must report STOPPED before a datadir copy or tree swap.
pub fn assert_production_mariadb_service_stopped(production_root: &Path) -> Result<()> {
    let (_, mysql) = resolve_production_services(production_root)?;
    if !code_matches(Some(current_state(&mysql)?), false) {
        return Err(MigrateError::GateBlocked(format!(
            "production MariaDB service ({mysql}) must be stopped before continuing; Windows reports it isn't"
        )));
    }
    Ok(())
}

/// Service STOPPED, production port free, and no blocking MariaDB server (see `cutover_mysqld_block_reason`).
pub fn assert_production_mariadb_stopped_for_cutover(
    work_root: &Path,
    production_root: &Path,
) -> Result<()> {
    assert_production_mariadb_service_stopped(production_root)?;
    if !crate::ports::is_production_mariadb_port_free(production_root) {
        let ep = crate::production_endpoints::parse_mariadb_endpoint(production_root);
        let reason = crate::ports::port_holder(ep.port)
            .map(|holder| crate::ports::port_in_use_message(ep.port, &holder))
            .unwrap_or_else(|| format!("port {} is still in use", ep.port));
        return Err(MigrateError::GateBlocked(format!(
            "production MariaDB {reason}"
        )));
    }
    if let Some(reason) = cutover_mysqld_block_reason(work_root, production_root) {
        let hint = if crate::test_db::isolated_test_db_is_running(work_root) {
            " Run `test db-stop` if the isolated test MariaDB (port 3307) is still up."
        } else {
            ""
        };
        return Err(MigrateError::GateBlocked(format!("{reason}{hint}")));
    }
    Ok(())
}

/// After production services were stopped, wait until production mysqld and
/// port 3306 stay clear for `stable`.
pub fn wait_for_production_mariadb_quiescence(
    work_root: &Path,
    production_root: &Path,
    stable: Duration,
    timeout: Duration,
) -> Result<()> {
    let start = Instant::now();
    let mut clear_since: Option<Instant> = None;
    while start.elapsed() < timeout {
        let blocked = cutover_mysqld_block_reason(work_root, production_root);
        let port_free = crate::ports::is_production_mariadb_port_free(production_root);
        if blocked.is_none() && port_free {
            let now = Instant::now();
            match clear_since {
                None => clear_since = Some(now),
                Some(since) if now.duration_since(since) >= stable => return Ok(()),
                Some(_) => {}
            }
        } else {
            clear_since = None;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(MigrateError::GateBlocked(
        format!(
            "MariaDB did not stay fully stopped and port {} free long enough after stopping the \
             service: {}. Services may be stopped; use wizard recovery to restart the original install, or close the named process and retry",
            crate::production_endpoints::parse_mariadb_endpoint(production_root).port,
            cutover_mysqld_block_reason(work_root, production_root).unwrap_or_else(|| {
                let port = crate::production_endpoints::parse_mariadb_endpoint(production_root).port;
                crate::ports::port_holder(port).map(|h| crate::ports::port_in_use_message(port, &h)).unwrap_or_else(|| "the production database port did not remain free".into())
            })
        ),
    ))
}

/// Polls `sc query <name>` until it reports the desired run state or
/// `timeout` elapses. Used by the cutover wizard to confirm a stop/start
/// request actually completed before relying on it (e.g. before renaming
/// the production tree out from under a service that might still be
/// running).
pub fn wait_for_service_state(name: &str, want_running: bool, timeout: Duration) -> Result<()> {
    wait_for_service_state_patiently(name, want_running, timeout, timeout)
}

/// `wait_for_service_state`, but while the service reports it's on its way
/// (`STOP_PENDING` or `START_PENDING`) it gets up to `pending_limit`: a
/// MariaDB slow shutdown, or crash recovery on start, can take far longer
/// than `timeout` on a large database. Any other state still fails at
/// `timeout`.
pub fn wait_for_service_state_patiently(
    name: &str,
    want_running: bool,
    timeout: Duration,
    pending_limit: Duration,
) -> Result<()> {
    wait_for_state_with(
        || current_state(name).ok(),
        name,
        want_running,
        timeout,
        pending_limit,
        Duration::from_millis(500),
    )
}

/// The wait itself, reading the state from `state` (`None`: couldn't tell).
fn wait_for_state_with(
    mut state: impl FnMut() -> Option<u32>,
    name: &str,
    want_running: bool,
    timeout: Duration,
    pending_limit: Duration,
    poll: Duration,
) -> Result<()> {
    let start = Instant::now();
    let mut reported = start;
    loop {
        let code = state();
        if code_matches(code, want_running) {
            return Ok(());
        }
        let pending = code_pending(code, want_running);
        if pending && reported.elapsed() >= Duration::from_secs(30) {
            reported = Instant::now();
            crate::jobs::report_progress(&format!(
                "Still waiting for {name} to {} ({} s so far; on a large database this can take a while)",
                if want_running { "start" } else { "stop" },
                start.elapsed().as_secs()
            ));
        }
        let timeout = if pending {
            pending_limit.max(timeout)
        } else {
            timeout
        };
        if start.elapsed() >= timeout {
            let target = if want_running { "RUNNING" } else { "STOPPED" };
            return Err(MigrateError::Other(format!(
                "service {name} did not reach {target} within {timeout:?}"
            )));
        }
        std::thread::sleep(poll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::ServiceInfo;

    #[test]
    fn the_wait_reads_the_state_code_not_sc_text() {
        // Pending, then stopped: no `sc query` text is involved at all, so a
        // translated STATE label can't stall the wait.
        let mut codes = [SERVICE_STOP_PENDING, SERVICE_STOP_PENDING, SERVICE_STOPPED].into_iter();
        wait_for_state_with(
            || codes.next(),
            "mysql",
            false,
            Duration::from_secs(5),
            Duration::from_secs(5),
            Duration::from_millis(1),
        )
        .unwrap();
        let mut codes = [SERVICE_START_PENDING, SERVICE_RUNNING].into_iter();
        wait_for_state_with(
            || codes.next(),
            "Apache2.4",
            true,
            Duration::from_secs(5),
            Duration::from_secs(5),
            Duration::from_millis(1),
        )
        .unwrap();
    }

    /// The real service manager, read-only, on a service every Windows runs.
    #[cfg(windows)]
    #[test]
    fn the_service_manager_reports_a_running_service_and_its_command_line() {
        assert_eq!(
            crate::discover::service_current_state("RpcSs").unwrap(),
            SERVICE_RUNNING
        );
        assert!(crate::discover::service_image_path("RpcSs")
            .unwrap()
            .to_ascii_lowercase()
            .contains("svchost.exe"));
        assert!(crate::discover::service_current_state("xampp-toolbox-no-such-service").is_err());
    }

    #[test]
    fn the_wait_fails_at_its_timeout_when_the_state_cant_be_read() {
        let err = wait_for_state_with(
            || None,
            "mysql",
            false,
            Duration::from_millis(20),
            Duration::from_secs(60),
            Duration::from_millis(1),
        )
        .unwrap_err();
        assert!(err.to_string().contains("did not reach STOPPED"), "{err}");
    }

    #[test]
    fn the_state_comes_from_the_service_manager_before_any_sc_text() {
        // The service manager answers: the text isn't read at all.
        let state = current_state_with(
            || Ok(SERVICE_RUNNING),
            || panic!("sc text must not be read when the service manager answers"),
            "mysql",
        )
        .unwrap();
        assert_eq!(state, SERVICE_RUNNING);
        // The manager can't be asked: English text still works as a fallback.
        let state = current_state_with(
            || Err(std::io::Error::other("access denied")),
            || Ok("        STATE              : 1  STOPPED".into()),
            "mysql",
        )
        .unwrap();
        assert_eq!(state, SERVICE_STOPPED);
        // Neither: an error naming the service, never a guessed state.
        let err = current_state_with(
            || Err(std::io::Error::other("access denied")),
            || Ok("        STATUS             : 1  STOPPED".into()),
            "mysql",
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("mysql") && err.to_string().contains("access denied"),
            "{err}"
        );
    }

    #[test]
    fn cutover_ignores_foreign_servers_but_blocks_ours_and_unreadable_paths() {
        let root = Path::new(r"D:\fixture-xampp");
        let work = Path::new(r"D:\fixture-work");
        let process = |path: &str| MysqldProcess {
            pid: 42,
            executable_path: path.into(),
        };
        assert!(cutover_block_from(
            &[process(r"C:\Program Files\MySQL\bin\mysqld.exe")],
            work,
            root
        )
        .is_none());
        for path in [
            r"D:\fixture-xampp\mysql\bin\mysqld.exe",
            r"D:\fixture-work\test\bin\mysqld.exe",
            "",
        ] {
            assert!(
                cutover_block_from(&[process(path)], work, root).is_some(),
                "{path}"
            );
        }
        assert!(path_is_strictly_under_root(
            Path::new(r"D:\fixture-xampp\php\php.exe"),
            Path::new(r"D:\")
        )
        .unwrap());
        assert!(
            !path_is_strictly_under_root(Path::new(r"D:\fixture-xampp-other\php.exe"), root)
                .unwrap()
        );
    }

    #[test]
    fn only_programs_the_services_stop_are_left_out_before_the_stop() {
        let root = Path::new(r"D:\xampp");
        let mut services = vec![
            svc("Apache", r#""D:\xampp\apache\bin\httpd.exe""#),
            svc("MariaDB", r#""D:\xampp\mysql\bin\mysqld.exe""#),
        ];
        let programs = vec![
            (1, r"D:\xampp\apache\bin\httpd.exe".into()),
            (2, r"D:\xampp\mysql\bin\mysqld.exe".into()),
            (3, r"D:\xampp\php\php.exe".into()),
        ];
        assert_eq!(
            programs_not_stopped_by_services(root, &programs, &services).unwrap(),
            vec![programs[2].clone()]
        );
        services[0].state = "STOPPED".into();
        assert_eq!(
            programs_not_stopped_by_services(root, &programs, &services).unwrap(),
            vec![programs[0].clone(), programs[2].clone()]
        );
        services[1].state = "START_PENDING".into();
        assert!(programs_not_stopped_by_services(root, &programs, &services).is_err());
        assert_eq!(tree_block_message(root, &[]), None);
        let message =
            tree_block_message(root, &[(42, r"D:\xampp\xampp-control.exe".into())]).unwrap();
        assert!(message.contains("xampp-control.exe (PID 42)"), "{message}");
    }

    fn svc(name: &str, image_path: &str) -> ServiceInfo {
        ServiceInfo {
            name: name.to_string(),
            state: "RUNNING".to_string(),
            image_path: image_path.to_string(),
        }
    }

    #[test]
    fn resolves_renamed_services_by_image_path() {
        let services = vec![
            svc(
                "XamppApache",
                r#""D:\xampp\apache\bin\httpd.exe" -k runservice"#,
            ),
            svc(
                "XamppMariaDB",
                r#""D:\xampp\mysql\bin\mysqld.exe" --defaults-file=..."#,
            ),
            svc(
                "UnrelatedService",
                r#"C:\Windows\System32\svchost.exe -k netsvcs"#,
            ),
        ];
        let (apache, mysql) =
            resolve_services_from_list(&services, Path::new(r"D:\xampp")).unwrap();
        assert_eq!(apache, "XamppApache");
        assert_eq!(mysql, "XamppMariaDB");
    }

    #[test]
    fn refuses_unrelated_stock_service_and_shared_prefix() {
        let services = vec![svc("Apache2.4", r#""C:\other-xampp\apache\bin\httpd.exe""#)];
        assert!(resolve_services_from_list(&services, Path::new(r"D:\xampp")).is_err());
        let services = vec![svc("Apache2.4", r#""D:\xampp-old\apache\bin\httpd.exe""#)];
        assert!(resolve_services_from_list(&services, Path::new(r"D:\xampp")).is_err());
    }

    #[test]
    fn services_running_from_a_folder_are_matched_by_path_not_prefix() {
        let services = vec![
            svc(
                "Apache2.4",
                r#""D:\xampp\apache\bin\httpd.exe" -k runservice"#,
            ),
            svc(
                "Other",
                r#""D:\xampp-test\apache\bin\httpd.exe" -k runservice"#,
            ),
        ];
        assert_eq!(
            services_from_list(&services, Path::new(r"D:\xampp")),
            ["Apache2.4"]
        );
        assert!(services_from_list(&services, Path::new(r"D:\xampp-copy")).is_empty());
    }

    #[test]
    fn an_unquoted_service_path_with_spaces_still_counts_as_running_from_the_folder() {
        let services = [svc(
            "mysql",
            r"D:\My Dev\xampp\mysql\bin\mysqld.exe --defaults-file=D:\My Dev\xampp\mysql\bin\my.ini mysql",
        )];
        assert_eq!(
            services_from_list(&services, Path::new(r"D:\My Dev\xampp")),
            ["mysql"]
        );
        // Choosing a service to stop stays strict: Windows itself could run D:\My.exe.
        assert!(find_owned_service(&services, Path::new(r"D:\My Dev\xampp"), MYSQLD_EXE).is_err());
    }

    #[test]
    fn only_database_processes_of_this_install_or_of_unknown_path_count() {
        let listing = "10\tD:\\xampp\\mysql\\bin\\mysqld.exe\n11\tC:\\Program Files\\MySQL\\bin\\mysqld.exe\n12\t\n13\tD:\\xampp-work\\recovery\\bin\\mysqld.exe\n";
        assert_eq!(
            database_pids_under(listing, Path::new(r"D:\xampp"), ""),
            [10, 12]
        );
    }

    #[test]
    fn a_path_mangled_by_the_wrong_code_page_is_never_counted_as_foreign() {
        // D:\Développement\xampp read through an OEM code page.
        let listing = "30\tD:\\D?veloppement\\xampp\\mysql\\bin\\mysqld.exe\n31\tC:\\Program Files\\MySQL\\bin\\mysqld.exe\n";
        assert_eq!(
            database_pids_under(listing, Path::new(r"D:\D\u{e9}veloppement\xampp"), ""),
            [30]
        );
        let mangled = MysqldProcess {
            pid: 30,
            executable_path: "D:\\D?veloppement\\xampp\\mysql\\bin\\mysqld.exe".into(),
        };
        assert!(
            cutover_block_from(&[mangled], Path::new(r"E:\work"), Path::new(r"E:\other")).is_some()
        );
        assert!(!path_unreadable(r"D:\xampp\mysql\bin\mysqld.exe"));
    }

    #[test]
    fn a_hidden_database_process_is_ruled_out_only_by_an_unambiguous_service_program_elsewhere() {
        let listing = "20\t\n21\t\n22\t\n23\t\n24\t\n";
        let services = "20\t\"D:\\xampp\\mysql\\bin\\mysqld.exe\" --defaults-file=\"D:\\xampp\\mysql\\bin\\my.ini\" mysql\n\
            21\t\"C:\\old\\xampp-displaced\\mysql\\bin\\mysqld.exe\" mysql\n\
            22\tC:\\old\\My Dev\\mysql\\bin\\mysqld.exe mysql\n\
            23\tD:\\a.exe\n23\tD:\\b.exe\n";
        let from = Path::new(r"C:\old\xampp-displaced");
        // 20 is production's service, readable without elevation: not the
        // source. 21 is the source's own service, 22 an ambiguous unquoted
        // path, 23 a shared host and 24 no service at all: none ruled out.
        assert_eq!(
            database_pids_under(listing, from, services),
            [21, 22, 23, 24]
        );
        assert_eq!(
            database_pids_under(listing, from, ""),
            [20, 21, 22, 23, 24],
            "no service listing"
        );
        assert_eq!(
            database_pids_under("22\t\n", Path::new(r"C:\old\My Dev"), services),
            [22]
        );
    }

    #[test]
    fn missing_services_message_says_how_to_register_them_not_to_reinstall() {
        let err = resolve_services_from_list(&[], Path::new(r"D:\xampp"))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Apache isn't installed as a Windows service"),
            "{err}"
        );
        assert!(
            err.contains("XAMPP Control Panel") && err.contains("Service column"),
            "{err}"
        );
        assert!(err.contains("Portable XAMPP"), "{err}");
        assert!(!err.contains("installer so"), "{err}");

        // Apache registered, MySQL not: MySQL is the one named.
        let apache_only = [crate::discover::ServiceInfo {
            name: "Apache2.4".into(),
            state: "RUNNING".into(),
            image_path: r#""D:\xampp\apache\bin\httpd.exe" -k runservice"#.into(),
        }];
        let err = resolve_services_from_list(&apache_only, Path::new(r"D:\xampp"))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("MySQL isn't installed as a Windows service"),
            "{err}"
        );
    }

    #[test]
    fn production_services_blocker_when_no_registered_services() {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-audit-svc-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("apache").join("bin")).unwrap();
        std::fs::create_dir_all(root.join("mysql").join("bin")).unwrap();
        let msg = production_services_blocker(&root).expect("should block");
        assert!(
            msg.contains("XAMPP Control Panel") && msg.contains("Portable XAMPP"),
            "{msg}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rollback_is_blocked_only_by_mysqld_from_either_install_or_an_unreadable_path() {
        let prod = Path::new(r"D:\xampp");
        let rollback = Path::new(r"D:\xampp-rollback");
        let p = |path: &str| MysqldProcess {
            pid: 7,
            executable_path: path.into(),
        };
        assert_eq!(
            rollback_block_from(
                &[
                    p(r"C:\Program Files\MariaDB 11\bin\mysqld.exe"),
                    p(r"D:\work\isolated\mysql\bin\mysqld.exe")
                ],
                prod,
                rollback
            ),
            None
        );
        assert!(
            rollback_block_from(&[p(r"D:\xampp\mysql\bin\mysqld.exe")], prod, rollback).is_some()
        );
        assert!(rollback_block_from(
            &[p(r"D:\xampp-rollback\mysql\bin\mysqld.exe")],
            prod,
            rollback
        )
        .is_some());
        assert!(rollback_block_from(&[p("")], prod, rollback).is_some());
    }

    /// Pass 34 L2: the cold copy, promote and rollback gates must see a
    /// server that runs as `mariadbd.exe`, not only `mysqld.exe`.
    #[test]
    fn mariadbd_counts_as_a_mariadb_server_in_every_process_gate() {
        assert!(MARIADB_PROCESS_QUERY.contains("Name='mysqld.exe'"));
        assert!(MARIADB_PROCESS_QUERY.contains("Name='mariadbd.exe'"));
        let prod = Path::new(r"D:\xampp");
        let work = Path::new(r"D:\xampp-work");
        let rollback = Path::new(r"D:\xampp-rollback");
        let p = |path: &str| MysqldProcess {
            pid: 9,
            executable_path: path.into(),
        };
        let live = [p(r"D:\xampp\mysql\bin\mariadbd.exe")];
        assert!(cutover_block_from(&live, work, prod).is_some());
        assert!(rollback_block_from(&live, prod, rollback).is_some());
        let test_copy = [p(r"D:\xampp-work\isolated\mysql\bin\mariadbd.exe")];
        assert!(cutover_block_from(&test_copy, work, prod).is_some());
        let hidden = cutover_block_from(&[p("")], work, prod).unwrap();
        assert!(hidden.contains("mariadbd.exe"), "{hidden}");
    }

    #[test]
    fn mysqld_under_xampp_original_is_not_production() {
        let prod = Path::new(r"D:\xampp");
        let sibling = r"D:\xampp-original\mysql\bin\mysqld.exe";
        assert!(!executable_under_root(sibling, prod));
        let real = r"D:\xampp\mysql\bin\mysqld.exe";
        assert!(executable_under_root(real, prod));
    }

    #[test]
    fn matches_case_insensitively() {
        let services = vec![
            svc("MyApache", r#""D:\XAMPP\APACHE\BIN\HTTPD.EXE""#),
            svc("MyDB", r#""D:\XAMPP\MYSQL\BIN\MYSQLD.EXE""#),
        ];
        let (apache, _) = resolve_services_from_list(&services, Path::new(r"d:\xampp")).unwrap();
        assert_eq!(apache, "MyApache");
    }

    fn temp_work_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-toolbox-test-svcbackup-{tag}-{nanos}"))
    }

    fn write_manifest(work_root: &Path, entries: Vec<ServiceBackupEntry>) {
        let dir = work_root.join("service-backup");
        std::fs::create_dir_all(&dir).unwrap();
        let report = ServiceBackupReport {
            created_at: Utc::now(),
            backup_dir: dir.clone(),
            services: entries,
        };
        std::fs::write(
            dir.join("service-backup-manifest.json"),
            serde_json::to_string_pretty(&report).unwrap(),
        )
        .unwrap();
    }

    fn entry(name: &str, image_path: &str) -> ServiceBackupEntry {
        ServiceBackupEntry {
            name: name.to_string(),
            sc_qc_path: PathBuf::new(),
            query_state_path: PathBuf::new(),
            image_path: image_path.to_string(),
        }
    }

    #[test]
    fn service_backup_exists_recognizes_renamed_services_by_image_path() {
        let work_root = temp_work_root("renamed");
        write_manifest(
            &work_root,
            vec![
                entry(
                    "XamppApache",
                    r#""D:\xampp\apache\bin\httpd.exe" -k runservice"#,
                ),
                entry(
                    "XamppMariaDB",
                    r#""D:\xampp\mysql\bin\mysqld.exe" --defaults-file=..."#,
                ),
            ],
        );
        assert!(
            service_backup_exists(&work_root),
            "a backup of renamed services should count, not just stock Apache2.4/mysql filenames"
        );
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn service_backup_exists_false_when_manifest_missing() {
        let work_root = temp_work_root("missing");
        assert!(!service_backup_exists(&work_root));
    }

    #[test]
    fn service_backup_exists_false_when_only_unrelated_services_backed_up() {
        let work_root = temp_work_root("unrelated");
        write_manifest(
            &work_root,
            vec![entry("Spooler", r#"C:\Windows\System32\spoolsv.exe"#)],
        );
        assert!(!service_backup_exists(&work_root));
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn service_backup_exists_false_when_only_one_of_apache_mysql_present() {
        let work_root = temp_work_root("half");
        write_manifest(
            &work_root,
            vec![entry("Apache2.4", r#""D:\xampp\apache\bin\httpd.exe""#)],
        );
        assert!(!service_backup_exists(&work_root));
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn service_backup_exists_true_for_stock_names_unchanged_behavior() {
        let work_root = temp_work_root("stock");
        write_manifest(
            &work_root,
            vec![
                entry(
                    "Apache2.4",
                    r#""D:\xampp\apache\bin\httpd.exe" -k runservice"#,
                ),
                entry(
                    "mysql",
                    r#"D:\xampp\mysql\bin\mysqld.exe --defaults-file=..."#,
                ),
            ],
        );
        assert!(service_backup_exists(&work_root));
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn rejects_path_traversal_attempts() {
        assert!(!is_safe_service_name("../evil"));
        assert!(!is_safe_service_name("..\\evil"));
        assert!(!is_safe_service_name("a/b"));
        assert!(!is_safe_service_name("a\\b"));
    }

    #[test]
    fn rejects_empty_name() {
        assert!(!is_safe_service_name(""));
    }

    #[test]
    fn rejects_leading_dash() {
        // sc.exe takes the service name as a positional argument, but
        // reject this anyway for consistency with is_safe_db_name and in
        // case this value is ever reused somewhere flag parsing applies.
        assert!(!is_safe_service_name("-verbose"));
        assert!(!is_safe_service_name("--help"));
    }

    #[test]
    fn accepts_ordinary_service_names() {
        assert!(is_safe_service_name("Apache2.4"));
        assert!(is_safe_service_name("mysql"));
    }

    // Verbatim shape of real `sc query <name>` output.
    const RUNNING_OUTPUT: &str = "SERVICE_NAME: Apache2.4\r\n        TYPE               : 10  WIN32_OWN_PROCESS\r\n        STATE              : 4  RUNNING\r\n                                (STOPPABLE, NOT_PAUSABLE, ACCEPTS_SHUTDOWN)\r\n";
    const STOPPED_OUTPUT: &str = "SERVICE_NAME: mysql\r\n        TYPE               : 10  WIN32_OWN_PROCESS\r\n        STATE              : 1  STOPPED\r\n";

    #[test]
    fn a_service_on_its_way_counts_as_pending_only_towards_that_state() {
        let stopping = "SERVICE_NAME: mysql\r\n        STATE              : 3  STOP_PENDING\r\n";
        let starting = "SERVICE_NAME: mysql\r\n        STATE              : 2  START_PENDING\r\n";
        assert!(state_pending(stopping, false) && !state_pending(stopping, true));
        assert!(state_pending(starting, true) && !state_pending(starting, false));
        assert!(
            !state_matches(stopping, false),
            "stop pending isn't stopped"
        );
        assert!(!state_pending(RUNNING_OUTPUT, false) && !state_pending(STOPPED_OUTPUT, true));
    }

    #[test]
    fn state_matches_detects_running() {
        assert!(state_matches(RUNNING_OUTPUT, true));
        assert!(!state_matches(RUNNING_OUTPUT, false));
    }

    #[test]
    fn a_refused_service_request_says_why_at_once() {
        service_request_result("mysql", true, Some(0), "").unwrap();
        service_request_result("mysql", true, Some(1056), "already running").unwrap();
        service_request_result("mysql", false, Some(1062), "not started").unwrap();
        let disabled =
            service_request_result("mysql", true, Some(1058), "[SC] StartService FAILED 1058")
                .unwrap_err()
                .to_string();
        assert!(disabled.contains("disabled"), "{disabled}");
        let other = service_request_result(
            "mysql",
            false,
            Some(1051),
            "[SC] ControlService FAILED 1051:\r\n dependent services",
        )
        .unwrap_err()
        .to_string();
        assert!(
            other.contains("1051") && other.contains("dependent services"),
            "{other}"
        );
        assert!(
            service_request_result("mysql", false, Some(1056), "").is_err(),
            "1056 is only fine for a start"
        );
        service_request_result("mysql", false, Some(1061), "cannot accept control messages")
            .unwrap();
    }

    #[test]
    fn only_a_settled_service_state_counts_as_running_or_stopped() {
        assert_eq!(service_running_from(RUNNING_OUTPUT), Some(true));
        assert_eq!(service_running_from(STOPPED_OUTPUT), Some(false));
        assert_eq!(service_running_from("STATE : 3  STOP_PENDING"), None);
        assert_eq!(service_running_from("STATE : 2  START_PENDING"), None);
        assert_eq!(service_running_from("STATE : 7  PAUSED"), None);
        assert_eq!(service_running_from("garbled"), None);
    }

    #[test]
    fn state_matches_detects_stopped() {
        assert!(state_matches(STOPPED_OUTPUT, false));
        assert!(!state_matches(STOPPED_OUTPUT, true));
    }

    #[test]
    fn a_service_name_never_stands_in_for_its_state() {
        let query = |name: &str, state: &str| {
            format!(
                "SERVICE_NAME: {name}\r\n        TYPE               : 10  WIN32_OWN_PROCESS\r\n        STATE              : {state}\r\n                                (NOT_STOPPABLE, NOT_PAUSABLE, IGNORES_SHUTDOWN)\r\n"
            )
        };
        let starting = query("RunningMariaDB", "2  START_PENDING");
        assert!(
            !state_matches(&starting, true),
            "start pending isn't running"
        );
        assert!(state_pending(&starting, true));
        assert_eq!(service_running_from(&starting), None);
        let stopped = query("RunningMariaDB", "1  STOPPED");
        assert!(!state_matches(&stopped, true));
        assert!(state_matches(&stopped, false));
        assert_eq!(service_running_from(&stopped), Some(false));
        let stopping = query("StoppedApache", "3  STOP_PENDING");
        assert!(
            !state_matches(&stopping, false),
            "stop pending isn't stopped"
        );
        assert!(state_pending(&stopping, false));
        let running = query("STOPPED_PENDING_PAUSED", "4  RUNNING");
        assert_eq!(service_running_from(&running), Some(true));
        assert!(!state_pending(&running, true) && !state_pending(&running, false));
        let paused = query("RUNNING", "7  PAUSED");
        assert_eq!(service_running_from(&paused), None);
        assert!(!state_matches(&paused, true) && !state_matches(&paused, false));
        let starting_name = query("START_PENDING", "1  STOPPED");
        assert!(!state_pending(&starting_name, true));
        assert!(state_matches(&starting_name, false));
    }

    #[test]
    fn an_ambiguous_or_unreadable_state_field_is_neither_state() {
        let twice = format!("{RUNNING_OUTPUT}{STOPPED_OUTPUT}");
        assert_eq!(service_running_from(&twice), None);
        assert!(!state_matches(&twice, true) && !state_matches(&twice, false));
        let words_only = "SERVICE_NAME: mysql\r\n        STATE              : RUNNING\r\n";
        assert_eq!(service_running_from(words_only), None);
        assert!(!state_matches(words_only, true));
    }

    /// Pass 33 L1: a service is production's only when its program is
    /// inside the production folder, on a folder boundary.
    #[test]
    fn services_are_matched_to_the_install_on_a_folder_boundary() {
        let base =
            std::env::temp_dir().join(format!("svc-boundary-{:016x}", rand::random::<u64>()));
        let root = base.join("xampp");
        let sibling = base.join("xampp-old");
        std::fs::create_dir_all(root.join("apache/bin")).unwrap();
        std::fs::create_dir_all(sibling.join("apache/bin")).unwrap();
        let svc = |name: &str, image_path: String| crate::discover::ServiceInfo {
            name: name.into(),
            state: "RUNNING".into(),
            image_path,
        };
        let services = vec![
            svc(
                "Apache2.4",
                format!(
                    "\"{}\" -k runservice",
                    root.join("apache/bin/httpd.exe").display()
                ),
            ),
            svc(
                "mysql",
                format!(
                    "{} --defaults-file=x mysql",
                    root.join("mysql/bin/mysqld.exe").display()
                ),
            ),
            svc(
                "OldApache",
                format!(
                    "\"{}\" -k runservice",
                    sibling.join("apache/bin/httpd.exe").display()
                ),
            ),
            svc(
                "Unrelated",
                r"C:\Windows\system32\svchost.exe -k netsvcs".into(),
            ),
        ];
        let names: Vec<_> = registrations_under_root(&services, &root)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, ["Apache2.4", "mysql"]);
        assert!(!service_runs_from(&services[2], &root));
        assert!(service_runs_from(&services[2], &sibling));
        // Case and separator style don't matter.
        let upper = root
            .join("apache/bin/httpd.exe")
            .display()
            .to_string()
            .to_uppercase()
            .replace('\\', "/");
        assert!(service_runs_from(&svc("Upper", upper), &root));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn state_matches_is_false_on_unrelated_text() {
        assert!(!state_matches("", true));
        assert!(!state_matches("", false));
        assert!(!state_matches(
            "FAILED 1060: The specified service does not exist",
            true
        ));
    }
}
