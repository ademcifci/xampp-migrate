//! Start, stop and the Start with Windows switch for an installed Mailpit
//! (docs/SERVERS_AND_MAILPIT_PLAN.md §2.7, §2.10, §2.12).
//!
//! Start and stop don't need production-write authorization when Mailpit runs
//! as the current user: they start or end only `<xampp>\mailpit\mailpit.exe`,
//! by its exact path. When the task exists and is enabled, Start runs the
//! task (Mailpit then runs as Local Service) and Stop ends it; both then need
//! administrator rights. Turning the task on or off is a write and needs the
//! same authorization as the other changes.
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

use super::check::{self, holder_words, START_WAIT};
use super::env::{Env, LiveEnv};
use super::layout::{self, MailpitJson};
use super::probe::{self, Info};
use super::task;
use super::{ensure_no_open_change, gate, Common};
use crate::error::{MigrateError, Result};

const STOP_WAIT: Duration = Duration::from_secs(10);

/// Starts Mailpit detached with the arguments in `json`, records the start,
/// and waits until it answers on its web port and greets as Mailpit on its
/// SMTP port. Returns what `/api/v1/info` says.
pub fn launch_detached(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    json: &MailpitJson,
) -> Result<Info> {
    let exe = layout::exe(root);
    let started = env
        .processes()
        .start_detached(&exe, &json.args, &layout::dir(root))?;
    crate::module_process::save_record(work, layout::MODULE_ID, &started)?;
    wait_until_answering(env, root, json)
}

pub(crate) fn wait_until_answering(env: &dyn Env, root: &Path, json: &MailpitJson) -> Result<Info> {
    let ports = json.ports();
    let exe = layout::exe(root);
    let mut info = None;
    let mut gone = false;
    check::poll(env, START_WAIT, || {
        info = env.info(ports.http);
        if info.is_some()
            && env
                .probe()
                .banner(ports.smtp)
                .as_deref()
                .is_some_and(probe::is_mailpit_banner)
        {
            return true;
        }
        // It ended on its own: waiting longer won't help.
        gone = env
            .processes()
            .find(&exe)
            .map(|f| f.is_empty())
            .unwrap_or(false);
        gone
    });
    match info {
        Some(info)
            if !gone
                && env
                    .probe()
                    .banner(ports.smtp)
                    .as_deref()
                    .is_some_and(probe::is_mailpit_banner) =>
        {
            Ok(info)
        }
        _ => {
            let how = if gone {
                "and ended right after it started".to_owned()
            } else {
                format!("within {} seconds", START_WAIT.as_secs())
            };
            Err(MigrateError::GateBlocked(format!(
                "Mailpit didn't answer on 127.0.0.1:{} (web page) and 127.0.0.1:{} (mail) {how}. Its log is {}.",
                ports.http,
                ports.smtp,
                layout::log_path(root).display()
            )))
        }
    }
}

/// Stops the Mailpit whose program is exactly this install's
/// `mailpit\mailpit.exe`, and nothing else. When the task is ours it is
/// ended first (a Mailpit under Local Service can only be ended that way).
/// Returns whether a Mailpit was running.
pub fn stop_mailpit(env: &dyn Env, root: &Path, task_name: Option<&str>) -> Result<bool> {
    let exe = layout::exe(root);
    if env.processes().find(&exe)?.is_empty() {
        return Ok(false);
    }
    if let Some(name) = task_name {
        if let Ok(Some(info)) = env.tasks().query(name) {
            if task::is_ours(&info, root) {
                // Best effort: the program may not have been started by it.
                let _ = env.tasks().end(name);
            }
        }
    }
    if !check::poll(env, Duration::from_secs(2), || {
        env.processes()
            .find(&exe)
            .map(|f| f.is_empty())
            .unwrap_or(false)
    }) {
        env.processes().stop(&exe)?;
    }
    if !check::poll(env, STOP_WAIT, || {
        env.processes()
            .find(&exe)
            .map(|f| f.is_empty())
            .unwrap_or(false)
    }) {
        return Err(MigrateError::GateBlocked(
            "Mailpit is still running after it was told to stop".into(),
        ));
    }
    Ok(true)
}

#[derive(Debug, Clone, Serialize)]
pub struct ControlReport {
    pub message: String,
    /// What was running or is now (version, messages).
    pub info: Option<Info>,
    pub changed: bool,
}

fn installed(root: &Path) -> Result<MailpitJson> {
    layout::load_json(root)?.ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "Mailpit isn't set up in {}; run `mailpit setup` first",
            root.display()
        ))
    })
}

/// The task, when it exists, is ours and is enabled.
fn usable_task(env: &dyn Env, root: &Path, json: &MailpitJson) -> Option<String> {
    let name = json.task_name.clone()?;
    match env.tasks().query(&name) {
        Ok(Some(info)) if task::is_ours(&info, root) && info.enabled => Some(name),
        _ => None,
    }
}

fn locks(
    root: &Path,
    work: &Path,
) -> Result<(
    crate::safety_io::OperationGuard,
    crate::safety_io::OperationGuard,
)> {
    crate::safety_io::separate(root, work)?;
    crate::safety_io::require_supported_paths(root, work)?;
    let production = crate::safety_io::operation_lock(root)?;
    let guard =
        crate::work_root_guard::assert_independent_work_root_access(work, "start or stop Mailpit")?;
    Ok((production, guard))
}

/// `mailpit start`.
/// Starts Mailpit the way it normally runs: through its Start with Windows
/// task when there is an enabled one of ours, otherwise detached as the
/// current user. Waits until it answers. The caller holds the locks and has
/// checked the ports.
pub(crate) fn start_running(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    json: &MailpitJson,
) -> Result<Info> {
    if let Some(name) = usable_task(env, root, json) {
        env.require_elevated("Starting Mailpit through its Start with Windows task")?;
        env.tasks().run(&name)?;
        wait_until_answering(env, root, json)
    } else {
        launch_detached(env, root, work, json)
    }
}

pub fn start(xampp_root: Option<&Path>, work_root: &Path) -> Result<ControlReport> {
    start_with(&LiveEnv::new(work_root), xampp_root, work_root)
}

pub fn start_with(env: &dyn Env, xampp_root: Option<&Path>, work: &Path) -> Result<ControlReport> {
    let root = crate::mariadb_update::resolve_root(xampp_root)?;
    let _locks = locks(&root, work)?;
    ensure_no_open_change(work)?;
    let json = installed(&root)?;
    let exe = layout::exe(&root);
    if !exe.is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "{} is missing; set Mailpit up again",
            exe.display()
        )));
    }
    if !env.processes().find(&exe)?.is_empty() {
        return Ok(ControlReport {
            message: "Mailpit is already running.".into(),
            info: env.info(json.http_port),
            changed: false,
        });
    }
    let ports = json.ports();
    for port in [ports.smtp, ports.http] {
        if let Some(who) = holder_words(&env.probe().holder(port)) {
            return Err(MigrateError::GateBlocked(format!(
                "port {port} is held by {who}, so Mailpit can't start. Stop that program, then try again."
            )));
        }
    }
    let info = start_running(env, &root, work, &json)?;
    Ok(ControlReport {
        message: format!(
            "Mailpit {} is running. Read mail at http://127.0.0.1:{}.",
            info.version, ports.http
        ),
        info: Some(info),
        changed: true,
    })
}

/// `mailpit stop`.
pub fn stop(xampp_root: Option<&Path>, work_root: &Path) -> Result<ControlReport> {
    stop_with(&LiveEnv::new(work_root), xampp_root, work_root)
}

pub fn stop_with(env: &dyn Env, xampp_root: Option<&Path>, work: &Path) -> Result<ControlReport> {
    let root = crate::mariadb_update::resolve_root(xampp_root)?;
    let _locks = locks(&root, work)?;
    ensure_no_open_change(work)?;
    let json = installed(&root)?;
    let task_name = json.task_name.clone();
    let was_running = stop_mailpit(env, &root, task_name.as_deref())?;
    Ok(ControlReport {
        message: if was_running {
            "Mailpit is stopped.".into()
        } else {
            "Mailpit wasn't running.".into()
        },
        info: None,
        changed: was_running,
    })
}

/// `mailpit task on`: registers Start with Windows.
pub fn task_on(env: &dyn Env, c: &Common) -> Result<ControlReport> {
    let g = gate(c, "Turning on Start with Windows")?;
    let root = g.root.clone();
    ensure_no_open_change(c.work_root)?;
    let mut json = installed(&root)?;
    env.require_elevated("Turning on Start with Windows")?;
    for sub in [layout::data_dir(&root), layout::logs_dir(&root)] {
        std::fs::create_dir_all(&sub)?;
        env.grant_local_service(&sub)?;
    }
    task::register_for(env.tasks(), task::TASK_NAME, &root, json.ports())?;
    match env.tasks().query(task::TASK_NAME)? {
        Some(info) if task::is_ours(&info, &root) && info.enabled => {}
        _ => {
            return Err(MigrateError::GateBlocked(
                "the task was registered but can't be read back as enabled".into(),
            ))
        }
    }
    json.task_name = Some(task::TASK_NAME.to_owned());
    layout::save_json(&root, &json)?;
    let running = !env.processes().find(&layout::exe(&root))?.is_empty();
    Ok(ControlReport {
        message: if running {
            "Mailpit will start with Windows. It's running now as you; the task takes over the next time Windows starts."
                .into()
        } else {
            "Mailpit will start with Windows.".into()
        },
        info: None,
        changed: true,
    })
}

/// `mailpit task off`: removes Start with Windows, leaving Mailpit's
/// running state alone.
pub fn task_off(env: &dyn Env, c: &Common) -> Result<ControlReport> {
    let g = gate(c, "Turning off Start with Windows")?;
    let root = g.root.clone();
    ensure_no_open_change(c.work_root)?;
    let mut json = installed(&root)?;
    env.require_elevated("Turning off Start with Windows")?;
    let removed = task::delete_if_ours(env.tasks(), task::TASK_NAME, &root)?;
    if json.task_name.is_some() {
        json.task_name = None;
        layout::save_json(&root, &json)?;
    }
    Ok(ControlReport {
        message: if removed {
            "Mailpit no longer starts with Windows. If it is running, it keeps running; use Stop to end it."
                .into()
        } else {
            "Mailpit wasn't set to start with Windows.".into()
        },
        info: None,
        changed: removed,
    })
}

pub fn run_task_on(c: &Common) -> Result<ControlReport> {
    task_on(&LiveEnv::new(c.work_root), c)
}

pub fn run_task_off(c: &Common) -> Result<ControlReport> {
    task_off(&LiveEnv::new(c.work_root), c)
}
