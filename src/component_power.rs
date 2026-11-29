//! Turn off / Turn back on for FileZilla Server, Mercury and Tomcat
//! (docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §4).
//!
//! Turning a component off stops its Windows service, sets the service to
//! Disabled and clears its `[Autostart]` flag in `xampp-control.ini`. Nothing
//! is deleted or renamed. Every previous setting goes into a journal in the
//! work folder before the first change, and Turn back on restores it. An
//! interrupted run is finished by repeating the same command.
//!
//! The work is done through [`ServiceManager`], an injected process list and
//! an injected ini path, so tests never touch a real service.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::component_service::{ServiceManager, StartType, WindowsServices};
use crate::discover::ServiceInfo;
use crate::error::{MigrateError, Result};

pub const IDS: [&str; 3] = ["filezilla", "mercury", "tomcat"];
const JOURNAL_DIR: &str = "extra-components";
const CONTROL_INI: &str = "xampp-control.ini";

struct Spec {
    name: &'static str,
    folder: &'static str,
    /// The key in the Control Panel's `[Autostart]` section.
    autostart_key: &'static str,
}

fn spec(id: &str) -> Result<Spec> {
    match id {
        "filezilla" => Ok(Spec {
            name: "FileZilla Server",
            folder: "FileZillaFTP",
            autostart_key: "FileZilla",
        }),
        "mercury" => Ok(Spec {
            name: "Mercury",
            folder: "MercuryMail",
            autostart_key: "Mercury",
        }),
        "tomcat" => Ok(Spec {
            name: "Tomcat",
            folder: "tomcat",
            autostart_key: "Tomcat",
        }),
        other => Err(MigrateError::GateBlocked(format!(
            "unknown component {other:?}; use filezilla, mercury or tomcat"
        ))),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerState {
    TurningOff,
    Off,
    TurningOn,
    On,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceRecord {
    pub name: String,
    pub previous_start_type: StartType,
    pub was_running: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PowerJournal {
    pub id: String,
    pub xampp_root: PathBuf,
    pub services: Vec<ServiceRecord>,
    /// The `[Autostart]` value before Turn off; `None` when the ini, the
    /// section or the key wasn't there (and so was left alone).
    pub autostart_previous: Option<String>,
    pub state: PowerState,
    pub time: String,
}

pub fn journal_path(work: &Path, id: &str) -> PathBuf {
    work.join(JOURNAL_DIR).join(format!("{id}-power.json"))
}

/// Missing is `None`; present but unreadable is an error, never "not off".
pub fn load_journal(work: &Path, id: &str) -> Result<Option<PowerJournal>> {
    match std::fs::read(journal_path(work, id)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "the Turn off record {id}-power.json in the work folder is unreadable; preserve it \
                 and restore a readable copy before turning {id} off or on"
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn save_journal(work: &Path, journal: &PowerJournal) -> Result<()> {
    let path = journal_path(work, &journal.id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(journal)?)?;
    Ok(())
}

fn set_state(work: &Path, journal: &mut PowerJournal, state: PowerState) -> Result<()> {
    journal.state = state;
    journal.time = chrono::Utc::now().to_rfc3339();
    save_journal(work, journal)
}

/// Unfinished Turn off / Turn back on records, for the recovery screen.
pub fn open_records(work: &Path) -> Vec<crate::component_swap::OpenRecord> {
    let mut out = Vec::new();
    for id in IDS {
        let name = spec(id).map(|s| s.name).unwrap_or(id);
        let file = format!("{JOURNAL_DIR}\\{id}-power.json");
        match load_journal(work, id) {
            Ok(None) => {}
            Ok(Some(j)) => match j.state {
                PowerState::TurningOff => out.push(crate::component_swap::OpenRecord {
                    what: format!("Turn off {name}"),
                    file,
                    detail: "turning_off".into(),
                }),
                PowerState::TurningOn => out.push(crate::component_swap::OpenRecord {
                    what: format!("Turn back on {name}"),
                    file,
                    detail: "turning_on".into(),
                }),
                PowerState::Off | PowerState::On => {}
            },
            Err(_) => out.push(crate::component_swap::OpenRecord {
                what: format!("Turn off {name}"),
                file,
                detail: "damaged".into(),
            }),
        }
    }
    let file = format!("{JOURNAL_DIR}\\mailpit-power.json");
    match crate::mailpit_update::power::load_record(work) {
        Ok(Some(r)) if r.state == PowerState::TurningOff => {
            out.push(crate::component_swap::OpenRecord {
                what: "Turn off Mailpit".into(),
                file,
                detail: "turning_off".into(),
            })
        }
        Ok(Some(r)) if r.state == PowerState::TurningOn => {
            out.push(crate::component_swap::OpenRecord {
                what: "Turn back on Mailpit".into(),
                file,
                detail: "turning_on".into(),
            })
        }
        Err(_) => out.push(crate::component_swap::OpenRecord {
            what: "Turn off Mailpit".into(),
            file,
            detail: "damaged".into(),
        }),
        _ => {}
    }
    out
}

// ---- the Control Panel's ini ---------------------------------------------

/// Careful line-based reading and editing of `xampp-control.ini`: only the
/// one value changes; every other byte (line endings, BOM, comments, the
/// code page) is kept as it was.
pub mod ini {
    fn lines(bytes: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
        let mut start = 0;
        bytes.split_inclusive(|b| *b == b'\n').map(move |line| {
            let at = start;
            start += line.len();
            (at, line)
        })
    }

    fn trimmed(line: &[u8]) -> &[u8] {
        let line = line.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(line);
        let is_space = |b: &u8| matches!(*b, b' ' | b'\t' | b'\r' | b'\n');
        let start = line.iter().position(|b| !is_space(b)).unwrap_or(line.len());
        let end = line
            .iter()
            .rposition(|b| !is_space(b))
            .map_or(start, |i| i + 1);
        &line[start..end]
    }

    fn section_name(line: &[u8]) -> Option<&[u8]> {
        let t = trimmed(line);
        let inner = t.strip_prefix(b"[")?.strip_suffix(b"]")?;
        Some(trimmed(inner))
    }

    /// Where `key`'s value starts and ends in `bytes` (after the `=`, up to
    /// the line ending), in the first `section` that has the key.
    fn find(bytes: &[u8], section: &str, key: &str) -> Option<(usize, usize)> {
        let mut inside = false;
        for (at, line) in lines(bytes) {
            if let Some(name) = section_name(line) {
                inside = name.eq_ignore_ascii_case(section.as_bytes());
                continue;
            }
            if !inside {
                continue;
            }
            let t = trimmed(line);
            if t.is_empty() || t[0] == b';' || t[0] == b'#' {
                continue;
            }
            let Some(eq) = line.iter().position(|b| *b == b'=') else {
                continue;
            };
            if trimmed(&line[..eq]).eq_ignore_ascii_case(key.as_bytes()) {
                let mut end = line.len();
                while end > eq + 1 && matches!(line[end - 1], b'\r' | b'\n') {
                    end -= 1;
                }
                return Some((at + eq + 1, at + end));
            }
        }
        None
    }

    /// The value of `key` in `[section]`, trimmed, or `None` if the section or
    /// the key is missing.
    pub fn get(bytes: &[u8], section: &str, key: &str) -> Option<String> {
        let (from, to) = find(bytes, section, key)?;
        Some(String::from_utf8_lossy(trimmed(&bytes[from..to])).into_owned())
    }

    /// `bytes` with the value changed, or `None` when the section or key
    /// isn't there (nothing is created).
    pub fn set(bytes: &[u8], section: &str, key: &str, value: &str) -> Option<Vec<u8>> {
        let (from, to) = find(bytes, section, key)?;
        let mut out = Vec::with_capacity(bytes.len() + value.len());
        out.extend_from_slice(&bytes[..from]);
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(&bytes[to..]);
        Some(out)
    }
}

fn read_autostart(ini_path: &Path, key: &str) -> Result<Option<String>> {
    match std::fs::read(ini_path) {
        Ok(bytes) => Ok(ini::get(&bytes, "Autostart", key)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Writes `value` over the existing `[Autostart]` key. A missing file,
/// section or key is left alone.
fn write_autostart(ini_path: &Path, key: &str, value: &str) -> Result<bool> {
    let bytes = match std::fs::read(ini_path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    match ini::set(&bytes, "Autostart", key, value) {
        Some(changed) if changed != bytes => {
            crate::safety_io::atomic_write(ini_path, &changed)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

// ---- what is running -------------------------------------------------------

/// The facts a run needs from the machine, injectable for tests.
pub struct Context<'a> {
    pub services: &'a dyn ServiceManager,
    /// Services whose program is inside the component's folder.
    pub registered: Vec<ServiceInfo>,
    /// (PID, executable) of every process running from the folder.
    pub processes: Vec<(u32, String)>,
    /// Tomcat only: a loopback port from its `server.xml` that answers. A
    /// Tomcat started by the Control Panel is java.exe from the Java folder,
    /// so it isn't among `processes`.
    pub tomcat_port: Option<u16>,
    pub ini_path: PathBuf,
}

/// Processes under the folder that no registered service runs, such as ones
/// the XAMPP Control Panel started. Returns their executable paths.
fn foreign_processes(ctx: &Context) -> Vec<String> {
    let norm = |p: &Path| {
        crate::safety_io::normalized(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    };
    let service_exes: Vec<String> = ctx
        .registered
        .iter()
        .filter_map(|s| crate::services::service_executable_lenient(&s.image_path))
        .map(|p| norm(&p))
        .collect();
    let mut out: Vec<String> = ctx
        .processes
        .iter()
        .filter(|(_, path)| !crate::services::path_mangled(path))
        .filter(|(_, path)| !service_exes.contains(&norm(Path::new(path))))
        .map(|(_, path)| path.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// A Tomcat that answers on its port while none of its services is running
/// was started from the Control Panel.
fn panel_tomcat_port(ctx: &Context) -> Option<u16> {
    let port = ctx.tomcat_port?;
    let service_runs = ctx
        .registered
        .iter()
        .any(|s| ctx.services.query(&s.name).is_ok_and(|state| state.running));
    (!service_runs).then_some(port)
}

fn exe_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

pub(crate) fn live_context<'a>(
    id: &str,
    root: &Path,
    folder: &Path,
    services: &'a dyn ServiceManager,
) -> Result<Context<'a>> {
    let all = crate::discover::list_services_via_sc()
        .map_err(|e| MigrateError::GateBlocked(format!("couldn't list Windows services ({e})")))?;
    let registered = all
        .into_iter()
        .filter(|s| crate::services::service_runs_from(s, folder))
        .collect();
    let processes = crate::services::processes_under(folder)
        .map_err(|e| {
            MigrateError::GateBlocked(format!("couldn't list the programs that are running ({e})"))
        })?
        .into_iter()
        .filter(|(_, path)| !crate::services::path_mangled(path))
        .collect();
    let tomcat_port = (id == "tomcat")
        .then(|| {
            crate::extra_components::tomcat_listening_port(
                root,
                &crate::extra_components::port_answers,
            )
        })
        .flatten();
    Ok(Context {
        services,
        registered,
        processes,
        tomcat_port,
        ini_path: root.join(CONTROL_INI),
    })
}

/// Why Tomcat counts as running from the XAMPP Control Panel (a program
/// from its folder that no service runs, or an answering port with no
/// running service), in words for a refusal; `None` when it doesn't. The
/// same test Turn off applies.
pub fn tomcat_running_from_control_panel(ctx: &Context) -> Option<String> {
    if let Some(exe) = foreign_processes(ctx).first() {
        return Some(format!("it runs {}", exe_name(exe)));
    }
    panel_tomcat_port(ctx).map(crate::extra_components::tomcat_port_description)
}

// ---- the check -------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct ServiceSummary {
    pub name: String,
    pub start_type: Option<StartType>,
    pub running: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComponentCheck {
    pub component: crate::extra_components::ExtraComponent,
    pub services: Vec<ServiceSummary>,
    /// Programs running from the folder that no service runs (started from
    /// the XAMPP Control Panel or by hand): executable file names.
    pub control_panel_processes: Vec<String>,
    /// The Control Panel's `[Autostart]` value; `None` when not set there.
    pub autostart: Option<String>,
    pub power_journal_state: Option<PowerState>,
    /// A problem with the support-data override, if any.
    pub support_warning: Option<String>,
    /// Set while the component's update is open: why Turn off can't run.
    pub turn_off_blocked: Option<String>,
    /// Set while the component's update is open: why Turn back on can't run.
    pub turn_on_blocked: Option<String>,
}

/// Read-only report for one component, or `None` when its folder is missing.
pub fn check(root: &Path, work: &Path, id: &str) -> Result<Option<ComponentCheck>> {
    let services = WindowsServices;
    let spec = spec(id)?;
    let folder = root.join(spec.folder);
    if !folder.is_dir() {
        return Ok(None);
    }
    // Listing problems leave the lists empty rather than failing a read-only check.
    let ctx = live_context(id, root, &folder, &services).unwrap_or(Context {
        services: &services,
        registered: Vec::new(),
        processes: Vec::new(),
        tomcat_port: None,
        ini_path: root.join(CONTROL_INI),
    });
    check_with(root, work, id, &ctx)
}

pub fn check_with(
    root: &Path,
    work: &Path,
    id: &str,
    ctx: &Context,
) -> Result<Option<ComponentCheck>> {
    let spec = spec(id)?;
    let Some(component) = crate::extra_components::detect_with(root, Some(work))
        .into_iter()
        .find(|c| c.id == id)
    else {
        return Ok(None);
    };
    let services = ctx
        .registered
        .iter()
        .map(|s| {
            let state = ctx.services.query(&s.name).ok();
            ServiceSummary {
                name: s.name.clone(),
                start_type: state.as_ref().map(|s| s.start_type),
                running: state.map(|s| s.running),
            }
        })
        .collect();
    Ok(Some(ComponentCheck {
        component,
        services,
        control_panel_processes: foreign_processes(ctx)
            .iter()
            .map(|p| exe_name(p))
            .chain(panel_tomcat_port(ctx).map(crate::extra_components::tomcat_port_description))
            .collect(),
        autostart: read_autostart(&ctx.ini_path, spec.autostart_key).unwrap_or(None),
        power_journal_state: load_journal(work, id).ok().flatten().map(|j| j.state),
        support_warning: crate::extra_components::override_problem(work),
        turn_off_blocked: update_block(root, work, id, true),
        turn_on_blocked: update_block(root, work, id, false),
    }))
}

/// [`check`] for every detected component, and Mailpit when this app set it
/// up (its Turn off is `mailpit_update::power`, not a Windows service).
pub fn check_all(root: &Path, work: &Path) -> Vec<ComponentCheck> {
    let mut all: Vec<ComponentCheck> = IDS
        .iter()
        .filter_map(|id| check(root, work, id).ok().flatten())
        .collect();
    if let Some(mailpit) = mailpit_check(root, work) {
        all.push(mailpit);
    }
    all
}

/// Mailpit as a component check: no services, its Turn off record, and the
/// reason Turn off / Turn back on can't run while a Mailpit change is open.
fn mailpit_check(root: &Path, work: &Path) -> Option<ComponentCheck> {
    let component = crate::mailpit_update::summary::as_extra_component(root)?;
    let blocked = crate::mailpit_update::journal::open_journal(work)
        .ok()
        .flatten()
        .map(|j| {
            format!(
                "{}; open Components, then Mailpit test mail to recover it first",
                crate::mailpit_update::journal::describe(&j)
            )
        });
    Some(ComponentCheck {
        component,
        services: Vec::new(),
        control_panel_processes: Vec::new(),
        autostart: None,
        power_journal_state: crate::mailpit_update::power::check_state(work),
        support_warning: None,
        turn_off_blocked: blocked.clone(),
        turn_on_blocked: blocked,
    })
}

fn mailpit_options<'a>(opts: &'a PowerOptions) -> Result<crate::mailpit_update::Common<'a>> {
    Ok(crate::mailpit_update::Common {
        xampp_root: opts.xampp_root,
        work_root: opts.work_root,
        typed_root: opts.typed_root,
        allow_production_writes: opts.allow_production_writes,
    })
}

// ---- turn off / turn on ------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct PowerReport {
    pub id: String,
    pub name: String,
    /// False when nothing needed doing.
    pub changed: bool,
    pub message: String,
    pub services: Vec<ServiceRecord>,
    pub autostart_changed: bool,
    pub state: Option<PowerState>,
}

pub struct PowerOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub id: &'a str,
    /// The install folder typed again.
    pub typed_root: &'a str,
    pub allow_production_writes: bool,
}

fn authorize(root: &Path, typed: &str, allow: bool, action: &str) -> Result<()> {
    if !allow {
        return Err(MigrateError::GateBlocked(format!(
            "{} is a real install. {action} needs production-write authorization (CLI: --approve \
             with --confirm-root and XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1, or typing the XAMPP \
             folder in the app, elevated).",
            root.display()
        )));
    }
    crate::component_swap::confirm_typed_root(typed, root)?;
    crate::elevation::require_elevated(action)
}

/// Common front of both directions: paths, authorization, locks. Calls `run`
/// with the live services and context while the locks are held.
fn with_locks<T>(
    opts: &PowerOptions,
    action: &str,
    run: impl FnOnce(&Spec, &Path, &Context) -> Result<T>,
) -> Result<T> {
    let spec = spec(opts.id)?;
    let root = std::path::absolute(crate::php_update::inventory::resolve_xampp_root(
        opts.xampp_root,
    )?)?;
    crate::safety_io::separate(&root, opts.work_root)?;
    crate::safety_io::require_supported_paths(&root, opts.work_root)?;
    authorize(&root, opts.typed_root, opts.allow_production_writes, action)?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work =
        crate::work_root_guard::assert_independent_work_root_access(opts.work_root, action)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(opts.work_root, action)?;
    let folder = root.join(spec.folder);
    if !folder.is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "{} has no {} folder, so there is no {} to change",
            root.display(),
            spec.folder,
            spec.name
        )));
    }
    let services = WindowsServices;
    let ctx = live_context(opts.id, &root, &folder, &services)?;
    run(&spec, &root, &ctx)
}

pub fn turn_off(opts: PowerOptions) -> Result<PowerReport> {
    if opts.id == "mailpit" {
        return crate::mailpit_update::power::run_turn_off(&mailpit_options(&opts)?);
    }
    let name = spec(opts.id)?.name;
    with_locks(&opts, &format!("Turning off {name}"), |_, root, ctx| {
        if opts.id == "tomcat" {
            crate::install_registry::claim(
                root,
                opts.work_root,
                crate::install_registry::Scope::Upgrade,
            )?;
        }
        turn_off_with(root, opts.work_root, opts.id, ctx)
    })
}

pub fn turn_on(opts: PowerOptions) -> Result<PowerReport> {
    if opts.id == "mailpit" {
        return crate::mailpit_update::power::run_turn_on(&mailpit_options(&opts)?);
    }
    let name = spec(opts.id)?.name;
    with_locks(&opts, &format!("Turning {name} back on"), |_, root, ctx| {
        turn_on_with(root, opts.work_root, opts.id, ctx)
    })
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

/// The component's update journal in `work`, when one is open for this
/// install (or can't be read): `Ok(Some(state))` for an open one, `Err` with
/// the reason for an unreadable one. Only Tomcat has an update journal so far.
fn open_update(root: &Path, work: &Path, id: &str) -> std::result::Result<Option<String>, String> {
    use crate::component_swap::Component;
    let component = match id {
        "tomcat" => Component::Tomcat,
        _ => return Ok(None),
    };
    let bytes = match std::fs::read(work.join(component.journal_file())) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let step = value
        .get("step")
        .and_then(|s| s.as_str())
        .ok_or_else(|| "it has no step".to_owned())?;
    if component.is_closed(step) {
        return Ok(None);
    }
    if let Some(other) = value.get("xampp_root").and_then(|r| r.as_str()) {
        if !same_root(Path::new(other), root) {
            return Ok(None);
        }
    }
    Ok(Some(step.replace('_', " ")))
}

/// Why Turn off (`turning_off`) or Turn back on can't run while the
/// component's update is open, or `None`.
pub fn update_block(root: &Path, work: &Path, id: &str, turning_off: bool) -> Option<String> {
    let name = spec(id).ok()?.name;
    match open_update(root, work, id) {
        Ok(None) => None,
        Ok(Some(state)) => Some(format!(
            "An update to {name} is still open ({state}). Finish it first, with Finish or Restore previous {name}, then turn it {}.",
            if turning_off { "off" } else { "back on" }
        )),
        Err(e) => Some(format!(
            "the {name} update record can't be read ({e}); open the {name} screen in Components to recover it first"
        )),
    }
}

/// Turn off, without authorization or locks (callers hold both).
pub fn turn_off_with(root: &Path, work: &Path, id: &str, ctx: &Context) -> Result<PowerReport> {
    let spec = spec(id)?;
    if let Some(reason) = update_block(root, work, id, true) {
        return Err(MigrateError::GateBlocked(reason));
    }
    let mut journal = match load_journal(work, id)? {
        Some(j) if j.state != PowerState::On => {
            if !same_root(&j.xampp_root, root) {
                return Err(MigrateError::GateBlocked(format!(
                    "{} was turned off in {}, not {}; turn it back on there first",
                    spec.name,
                    j.xampp_root.display(),
                    root.display()
                )));
            }
            match j.state {
                PowerState::TurningOn => {
                    return Err(MigrateError::GateBlocked(format!(
                        "turning {} back on was interrupted; run Turn back on to finish it first",
                        spec.name
                    )))
                }
                PowerState::Off => {
                    return Ok(PowerReport {
                        id: id.into(),
                        name: spec.name.into(),
                        changed: false,
                        message: format!("{} is already turned off.", spec.name),
                        services: j.services.clone(),
                        autostart_changed: false,
                        state: Some(PowerState::Off),
                    })
                }
                _ => Some(j),
            }
        }
        // None, or a finished Turn back on: start afresh.
        _ => None,
    };

    // A program the Control Panel started is never ended by this app.
    let foreign = foreign_processes(ctx);
    if let Some(exe) = foreign.first() {
        return Err(MigrateError::GateBlocked(format!(
            "{} is running from the XAMPP Control Panel ({}). Stop it there first, then turn it \
             off; XAMPP Toolbox doesn't end programs it didn't start.",
            spec.name,
            exe_name(exe)
        )));
    }

    if let Some(port) = panel_tomcat_port(ctx) {
        return Err(MigrateError::GateBlocked(format!(
            "{} may be running from the XAMPP Control Panel ({}). Check the listener and stop it there \
             first, then turn it off; XAMPP Toolbox doesn't end programs it didn't start.",
            spec.name, crate::extra_components::tomcat_port_description(port)
        )));
    }

    if journal.is_none() {
        let autostart = read_autostart(&ctx.ini_path, spec.autostart_key)?;
        let wants_autostart_off = autostart.as_deref().is_some_and(|v| v.trim() != "0");
        if ctx.registered.is_empty() && !wants_autostart_off {
            return Ok(PowerReport {
                id: id.into(),
                name: spec.name.into(),
                changed: false,
                message: format!(
                    "Nothing to turn off: {} has no Windows service and isn't set to start with \
                     the XAMPP Control Panel.",
                    spec.name
                ),
                services: Vec::new(),
                autostart_changed: false,
                state: None,
            });
        }
        crate::jobs::check_cancelled()?;
        let mut records = Vec::new();
        for s in &ctx.registered {
            let state = ctx.services.query(&s.name)?;
            records.push(ServiceRecord {
                name: s.name.clone(),
                previous_start_type: state.start_type,
                was_running: state.running,
            });
        }
        let fresh = PowerJournal {
            id: id.into(),
            xampp_root: root.to_path_buf(),
            services: records,
            autostart_previous: autostart,
            state: PowerState::TurningOff,
            time: chrono::Utc::now().to_rfc3339(),
        };
        // Before the first change.
        save_journal(work, &fresh)?;
        journal = Some(fresh);
    }
    let mut journal = journal.expect("journal exists by now");

    for record in &journal.services {
        if ctx.services.query(&record.name)?.running {
            crate::jobs::report_progress(&format!("Stopping the {} service", record.name));
            ctx.services.stop(&record.name)?;
        }
        crate::jobs::report_progress(&format!("Disabling the {} service", record.name));
        ctx.services
            .set_start_type(&record.name, StartType::Disabled)?;
    }
    let mut autostart_changed = false;
    if journal.autostart_previous.is_some() {
        autostart_changed = write_autostart(&ctx.ini_path, spec.autostart_key, "0")?;
    }
    set_state(work, &mut journal, PowerState::Off)?;
    Ok(PowerReport {
        id: id.into(),
        name: spec.name.into(),
        changed: true,
        message: format!(
            "{} is turned off: {} stopped and disabled{}. Nothing was deleted.",
            spec.name,
            crate::plural(journal.services.len(), "service"),
            if autostart_changed {
                ", and it no longer starts with the XAMPP Control Panel"
            } else {
                ""
            }
        ),
        services: journal.services.clone(),
        autostart_changed,
        state: Some(PowerState::Off),
    })
}

/// Turn back on, without authorization or locks (callers hold both).
pub fn turn_on_with(root: &Path, work: &Path, id: &str, ctx: &Context) -> Result<PowerReport> {
    let spec = spec(id)?;
    if let Some(reason) = update_block(root, work, id, false) {
        return Err(MigrateError::GateBlocked(reason));
    }
    let mut journal = load_journal(work, id)?
        .filter(|j| j.state != PowerState::On)
        .ok_or_else(|| {
            MigrateError::GateBlocked(format!(
                "{} has no Turn off record in this work folder. If it was turned off from another work folder, choose that folder in Settings and turn it back on there, or set its service back in Windows Services.",
                spec.name
            ))
        })?;
    if !same_root(&journal.xampp_root, root) {
        return Err(MigrateError::GateBlocked(format!(
            "{} was turned off in {}, not {}",
            spec.name,
            journal.xampp_root.display(),
            root.display()
        )));
    }
    if journal.state == PowerState::TurningOff {
        return Err(MigrateError::GateBlocked(format!(
            "turning {} off was interrupted; run Turn off to finish it first, then turn it back on",
            spec.name
        )));
    }
    set_state(work, &mut journal, PowerState::TurningOn)?;
    for record in &journal.services {
        crate::jobs::report_progress(&format!("Restoring the {} service", record.name));
        ctx.services
            .set_start_type(&record.name, record.previous_start_type)?;
        if record.was_running && !ctx.services.query(&record.name)?.running {
            crate::jobs::report_progress(&format!("Starting the {} service", record.name));
            ctx.services.start(&record.name)?;
        }
    }
    let mut autostart_changed = false;
    if let Some(previous) = &journal.autostart_previous {
        autostart_changed = write_autostart(&ctx.ini_path, spec.autostart_key, previous)?;
    }
    set_state(work, &mut journal, PowerState::On)?;
    Ok(PowerReport {
        id: id.into(),
        name: spec.name.into(),
        changed: true,
        message: format!(
            "{} is turned back on: {} restored{}.",
            spec.name,
            crate::plural(journal.services.len(), "service"),
            if autostart_changed {
                ", and it starts with the XAMPP Control Panel again"
            } else {
                ""
            }
        ),
        services: journal.services.clone(),
        autostart_changed,
        state: Some(PowerState::On),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component_service::fake::FakeServices;

    const SVC_EXE: &str = r"C:\fake\xampp\tomcat\bin\tomcat8.exe";

    struct Fixture {
        base: PathBuf,
        root: PathBuf,
        work: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let base = std::env::temp_dir().join(format!("power-{:016x}", rand::random::<u64>()));
            let root = base.join("xampp");
            let work = base.join("work");
            std::fs::create_dir_all(root.join("tomcat")).unwrap();
            std::fs::create_dir_all(&work).unwrap();
            Self { base, root, work }
        }

        fn ini(&self) -> PathBuf {
            self.root.join(CONTROL_INI)
        }

        fn ctx<'a>(&self, fake: &'a FakeServices, processes: Vec<(u32, String)>) -> Context<'a> {
            let registered = fake
                .services
                .borrow()
                .iter()
                .map(|(name, s)| ServiceInfo {
                    name: name.clone(),
                    state: String::new(),
                    image_path: s.image_path.clone(),
                })
                .collect();
            Context {
                services: fake,
                registered,
                processes,
                tomcat_port: None,
                ini_path: self.ini(),
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn tomcat_fake(start: StartType, running: bool) -> FakeServices {
        FakeServices::with(
            "Tomcat8",
            start,
            running,
            &format!("\"{SVC_EXE}\" //RS//Tomcat8"),
        )
    }

    #[test]
    fn off_then_on_restores_everything() {
        let f = Fixture::new();
        std::fs::write(
            f.ini(),
            b"[Autostart]\r\nApache=1\r\nTomcat=1\r\nMercury=0\r\n[Other]\r\nTomcat=keep\r\n",
        )
        .unwrap();
        let fake = tomcat_fake(StartType::AutomaticDelayed, true);
        let ctx = f.ctx(&fake, vec![(7, SVC_EXE.to_owned())]);

        let off = turn_off_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        assert!(off.changed);
        let state = fake.state("Tomcat8");
        assert_eq!(state.start_type, StartType::Disabled);
        assert!(!state.running);
        assert_eq!(
            std::fs::read(f.ini()).unwrap(),
            b"[Autostart]\r\nApache=1\r\nTomcat=0\r\nMercury=0\r\n[Other]\r\nTomcat=keep\r\n"
        );
        let journal = load_journal(&f.work, "tomcat").unwrap().unwrap();
        assert_eq!(journal.state, PowerState::Off);
        assert_eq!(journal.autostart_previous.as_deref(), Some("1"));

        let again = turn_off_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        assert!(!again.changed, "already off");

        let on = turn_on_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        assert!(on.changed);
        let state = fake.state("Tomcat8");
        assert_eq!(state.start_type, StartType::AutomaticDelayed);
        assert!(state.running);
        assert_eq!(
            std::fs::read(f.ini()).unwrap(),
            b"[Autostart]\r\nApache=1\r\nTomcat=1\r\nMercury=0\r\n[Other]\r\nTomcat=keep\r\n"
        );
        assert_eq!(
            load_journal(&f.work, "tomcat").unwrap().unwrap().state,
            PowerState::On
        );
        assert!(turn_on_with(&f.root, &f.work, "tomcat", &ctx).is_err());
        // A new Turn off overwrites the finished record.
        assert!(
            turn_off_with(&f.root, &f.work, "tomcat", &ctx)
                .unwrap()
                .changed
        );
    }

    #[test]
    fn a_stopped_service_stays_stopped_after_turn_on() {
        let f = Fixture::new();
        let fake = tomcat_fake(StartType::Manual, false);
        let ctx = f.ctx(&fake, vec![]);
        turn_off_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        turn_on_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        let state = fake.state("Tomcat8");
        assert_eq!(state.start_type, StartType::Manual);
        assert!(!state.running);
        assert!(!fake.calls().iter().any(|c| c.starts_with("start ")));
    }

    #[test]
    fn a_program_started_elsewhere_refuses_before_any_change() {
        let f = Fixture::new();
        let fake = tomcat_fake(StartType::Automatic, true);
        let ctx = f.ctx(
            &fake,
            vec![
                (7, SVC_EXE.to_uppercase()),
                (9, r"C:\fake\xampp\tomcat\bin\jstat.exe".to_owned()),
            ],
        );
        let error = turn_off_with(&f.root, &f.work, "tomcat", &ctx)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(
                "Tomcat is running from the XAMPP Control Panel (jstat.exe). Stop it there first, \
                 then turn it off; XAMPP Toolbox doesn't end programs it didn't start."
            ),
            "{error}"
        );
        assert!(load_journal(&f.work, "tomcat").unwrap().is_none());
        assert!(fake.calls().iter().all(|c| c.starts_with("query")));
        assert!(fake.state("Tomcat8").running);
    }

    #[test]
    fn a_control_panel_tomcat_is_found_by_its_port_and_refused() {
        let f = Fixture::new();
        // No Tomcat service, and java.exe isn't under tomcat\ at all.
        let fake = FakeServices::default();
        let mut ctx = f.ctx(&fake, vec![]);
        ctx.tomcat_port = Some(8005);
        let error = turn_off_with(&f.root, &f.work, "tomcat", &ctx)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("port 8005") && error.contains("doesn't end programs"),
            "{error}"
        );
        assert!(load_journal(&f.work, "tomcat").unwrap().is_none());
        assert!(fake.calls().is_empty());
        // The same with a stopped service registered.
        let stopped = tomcat_fake(StartType::Automatic, false);
        let mut ctx = f.ctx(&stopped, vec![]);
        ctx.tomcat_port = Some(8080);
        assert!(turn_off_with(&f.root, &f.work, "tomcat", &ctx).is_err());
        assert!(load_journal(&f.work, "tomcat").unwrap().is_none());
        // The check reports it too.
        let report = check_with(&f.root, &f.work, "tomcat", &ctx)
            .unwrap()
            .unwrap();
        assert!(report.control_panel_processes[0].contains("listening on port 8080"));
    }

    #[test]
    fn a_running_service_with_an_open_port_turns_off_normally() {
        let f = Fixture::new();
        let fake = tomcat_fake(StartType::Automatic, true);
        let mut ctx = f.ctx(&fake, vec![(7, SVC_EXE.to_owned())]);
        ctx.tomcat_port = Some(8005);
        let report = check_with(&f.root, &f.work, "tomcat", &ctx)
            .unwrap()
            .unwrap();
        assert!(report.control_panel_processes.is_empty());
        let off = turn_off_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        assert!(off.changed);
        assert!(!fake.state("Tomcat8").running);
    }

    #[test]
    fn nothing_listening_means_nothing_running() {
        let f = Fixture::new();
        let fake = tomcat_fake(StartType::Automatic, false);
        let ctx = f.ctx(&fake, vec![]);
        assert_eq!(panel_tomcat_port(&ctx), None);
        assert!(
            turn_off_with(&f.root, &f.work, "tomcat", &ctx)
                .unwrap()
                .changed
        );
    }

    #[test]
    fn journal_exists_before_the_first_change_and_a_retry_completes() {
        let f = Fixture::new();
        std::fs::write(f.ini(), b"[Autostart]\nTomcat=1\n").unwrap();
        let fake = tomcat_fake(StartType::Automatic, true);
        fake.fail_set_start.set(true);
        let ctx = f.ctx(&fake, vec![]);
        assert!(turn_off_with(&f.root, &f.work, "tomcat", &ctx).is_err());
        let journal = load_journal(&f.work, "tomcat").unwrap().unwrap();
        assert_eq!(journal.state, PowerState::TurningOff);
        assert_eq!(
            journal.services[0].previous_start_type,
            StartType::Automatic
        );
        assert!(journal.services[0].was_running);
        assert_eq!(open_records(&f.work).len(), 1);
        // The ini wasn't touched yet.
        assert_eq!(std::fs::read(f.ini()).unwrap(), b"[Autostart]\nTomcat=1\n");
        // Turning on is refused while the other direction is open.
        assert!(turn_on_with(&f.root, &f.work, "tomcat", &ctx).is_err());

        fake.fail_set_start.set(false);
        turn_off_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        assert_eq!(fake.state("Tomcat8").start_type, StartType::Disabled);
        assert_eq!(std::fs::read(f.ini()).unwrap(), b"[Autostart]\nTomcat=0\n");
        // The retry kept what the first attempt recorded.
        let journal = load_journal(&f.work, "tomcat").unwrap().unwrap();
        assert_eq!(journal.state, PowerState::Off);
        assert!(journal.services[0].was_running);
        assert!(open_records(&f.work).is_empty());
    }

    #[test]
    fn an_interrupted_turn_on_resumes() {
        let f = Fixture::new();
        let fake = tomcat_fake(StartType::Automatic, true);
        let ctx = f.ctx(&fake, vec![]);
        turn_off_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        fake.fail_set_start.set(true);
        assert!(turn_on_with(&f.root, &f.work, "tomcat", &ctx).is_err());
        assert_eq!(
            load_journal(&f.work, "tomcat").unwrap().unwrap().state,
            PowerState::TurningOn
        );
        assert_eq!(open_records(&f.work)[0].detail, "turning_on");
        fake.fail_set_start.set(false);
        turn_on_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        let state = fake.state("Tomcat8");
        assert_eq!(state.start_type, StartType::Automatic);
        assert!(state.running);
    }

    #[test]
    fn no_service_and_no_ini_only_reports_nothing_to_turn_off() {
        let f = Fixture::new();
        let fake = FakeServices::default();
        let ctx = f.ctx(&fake, vec![]);
        let report = turn_off_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        assert!(!report.changed);
        assert!(report.message.starts_with("Nothing to turn off"));
        assert!(!journal_path(&f.work, "tomcat").exists());
        assert!(!f.ini().exists(), "the ini isn't created");
    }

    #[test]
    fn a_missing_autostart_key_is_left_absent() {
        let f = Fixture::new();
        let original = b"[Autostart]\r\nApache=1\r\n";
        std::fs::write(f.ini(), original).unwrap();
        let fake = tomcat_fake(StartType::Automatic, false);
        let ctx = f.ctx(&fake, vec![]);
        turn_off_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        assert_eq!(std::fs::read(f.ini()).unwrap(), original);
        assert_eq!(
            load_journal(&f.work, "tomcat")
                .unwrap()
                .unwrap()
                .autostart_previous,
            None
        );
        turn_on_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        assert_eq!(std::fs::read(f.ini()).unwrap(), original);
    }

    #[test]
    fn autostart_alone_is_enough_to_turn_off() {
        let f = Fixture::new();
        std::fs::write(f.ini(), b"[Autostart]\nTomcat=1\n").unwrap();
        let fake = FakeServices::default();
        let ctx = f.ctx(&fake, vec![]);
        let report = turn_off_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        assert!(report.changed && report.autostart_changed);
        turn_on_with(&f.root, &f.work, "tomcat", &ctx).unwrap();
        assert_eq!(std::fs::read(f.ini()).unwrap(), b"[Autostart]\nTomcat=1\n");
    }

    #[test]
    fn check_reports_services_processes_and_journal() {
        let f = Fixture::new();
        std::fs::write(f.ini(), b"[Autostart]\nTomcat=1\n").unwrap();
        let fake = tomcat_fake(StartType::Automatic, true);
        let ctx = f.ctx(
            &fake,
            vec![(9, r"C:\fake\xampp\tomcat\bin\java.exe".to_owned())],
        );
        let report = check_with(&f.root, &f.work, "tomcat", &ctx)
            .unwrap()
            .unwrap();
        assert_eq!(report.services[0].name, "Tomcat8");
        assert_eq!(report.services[0].start_type, Some(StartType::Automatic));
        assert_eq!(report.services[0].running, Some(true));
        assert_eq!(report.control_panel_processes, ["java.exe"]);
        assert_eq!(report.autostart.as_deref(), Some("1"));
        assert_eq!(report.power_journal_state, None);
        assert_eq!(report.support_warning, None);
        std::fs::write(
            crate::extra_components::support_override_path(&f.work),
            b"nope",
        )
        .unwrap();
        let report = check_with(&f.root, &f.work, "tomcat", &ctx)
            .unwrap()
            .unwrap();
        assert!(report.support_warning.unwrap().contains("left as it is"));
        assert!(check_with(&f.root, &f.work, "mercury", &ctx)
            .unwrap()
            .is_none());
    }

    fn tomcat_update_journal(f: &Fixture, step: &str) {
        let now = chrono::Utc::now();
        std::fs::write(
            f.work.join(crate::tomcat_update::switch::JOURNAL_FILE),
            serde_json::to_vec(&serde_json::json!({
                "xampp_root": f.root, "mode": "service", "from_version": "8.5.96",
                "to_version": "9.0.124", "from_major": 8, "to_major": 9,
                "line_change": true, "javax_conversion": false, "was_running": true,
                "previous_dir": f.root.join("tomcat-previous-8.5.96"),
                "incoming_dir": f.root.join("tomcat-incoming-9.0.124"),
                "auto_rollback": true, "step": step, "started_at": now, "updated_at": now,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn turn_off_and_on_refuse_while_an_update_is_open_and_change_nothing() {
        for step in ["switched", "swapped"] {
            let f = Fixture::new();
            std::fs::write(f.ini(), b"[Autostart]\nTomcat=1\n").unwrap();
            let fake = tomcat_fake(StartType::Automatic, true);
            let ctx = f.ctx(&fake, vec![(7, SVC_EXE.to_owned())]);
            tomcat_update_journal(&f, step);
            let error = turn_off_with(&f.root, &f.work, "tomcat", &ctx)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!(
                    "An update to Tomcat is still open ({step}). Finish it first, with Finish or Restore previous Tomcat, then turn it off."
                )),
                "{error}"
            );
            let error = turn_on_with(&f.root, &f.work, "tomcat", &ctx)
                .unwrap_err()
                .to_string();
            assert!(error.ends_with("then turn it back on."), "{error}");
            assert_eq!(fake.state("Tomcat8").start_type, StartType::Automatic);
            assert!(fake.state("Tomcat8").running);
            assert!(load_journal(&f.work, "tomcat").unwrap().is_none());
            assert_eq!(std::fs::read(f.ini()).unwrap(), b"[Autostart]\nTomcat=1\n");
            let check = check_with(&f.root, &f.work, "tomcat", &ctx)
                .unwrap()
                .unwrap();
            assert!(check.turn_off_blocked.is_some() && check.turn_on_blocked.is_some());
        }
    }

    #[test]
    fn an_unreadable_update_record_refuses_and_a_closed_one_does_not() {
        let f = Fixture::new();
        let fake = tomcat_fake(StartType::Automatic, true);
        let ctx = f.ctx(&fake, vec![(7, SVC_EXE.to_owned())]);
        std::fs::write(
            f.work.join(crate::tomcat_update::switch::JOURNAL_FILE),
            b"{ not json",
        )
        .unwrap();
        let error = turn_off_with(&f.root, &f.work, "tomcat", &ctx)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("the Tomcat update record can't be read ("),
            "{error}"
        );
        assert!(error.contains("screen in Components to recover it first"));
        // Closed: rolled back (a finalized update has no journal at all).
        tomcat_update_journal(&f, "rolled_back");
        assert!(
            turn_off_with(&f.root, &f.work, "tomcat", &ctx)
                .unwrap()
                .changed
        );
        std::fs::remove_file(f.work.join(crate::tomcat_update::switch::JOURNAL_FILE)).unwrap();
        assert!(
            turn_on_with(&f.root, &f.work, "tomcat", &ctx)
                .unwrap()
                .changed
        );
    }

    #[test]
    fn unknown_component_is_refused() {
        assert!(spec("apache").is_err());
    }

    #[test]
    fn production_writes_need_authorization() {
        let root = Path::new(r"D:\xampp");
        assert!(authorize(root, r"D:\xampp", false, "Turning off Tomcat")
            .unwrap_err()
            .to_string()
            .contains("production-write authorization"));
        assert!(authorize(root, r"D:\other", true, "Turning off Tomcat").is_err());
    }

    mod ini_editor {
        use super::super::ini;

        #[test]
        fn reads_and_sets_only_the_one_value() {
            let text = b"; hi\r\n[Autostart]\r\n# c\r\nFileZilla = 1 \r\nTomcat=1\r\nlast=2";
            assert_eq!(
                ini::get(text, "Autostart", "filezilla").as_deref(),
                Some("1")
            );
            let out = ini::set(text, "autostart", "FileZilla", "0").unwrap();
            assert_eq!(
                out,
                b"; hi\r\n[Autostart]\r\n# c\r\nFileZilla =0\r\nTomcat=1\r\nlast=2"
            );
        }

        #[test]
        fn handles_lf_bom_and_last_line_without_a_newline() {
            let mut text = vec![0xEF, 0xBB, 0xBF];
            text.extend_from_slice(b"[Autostart]\nTomcat=1");
            let out = ini::set(&text, "Autostart", "Tomcat", "0").unwrap();
            assert_eq!(&out[..3], &[0xEF, 0xBB, 0xBF]);
            assert_eq!(&out[3..], b"[Autostart]\nTomcat=0");
        }

        #[test]
        fn missing_section_or_key_changes_nothing() {
            assert!(ini::set(b"[Other]\nTomcat=1\n", "Autostart", "Tomcat", "0").is_none());
            assert!(ini::set(b"[Autostart]\nApache=1\n", "Autostart", "Tomcat", "0").is_none());
            assert_eq!(ini::get(b"", "Autostart", "Tomcat"), None);
        }

        #[test]
        fn commented_keys_and_other_sections_are_ignored() {
            let text = b"[Autostart]\n;Tomcat=1\n#Tomcat=1\n[Other]\nTomcat=5\n";
            assert_eq!(ini::get(text, "Autostart", "Tomcat"), None);
            assert_eq!(ini::get(text, "Other", "Tomcat").as_deref(), Some("5"));
        }

        #[test]
        fn non_utf8_bytes_survive() {
            let text = b"[Paths]\nx=caf\xe9\n[Autostart]\nTomcat=1\n";
            let out = ini::set(text, "Autostart", "Tomcat", "0").unwrap();
            assert_eq!(out, b"[Paths]\nx=caf\xe9\n[Autostart]\nTomcat=0\n");
        }
    }
}
