//! Turn off / Turn back on for Mailpit (docs/SERVERS_AND_MAILPIT_PLAN.md
//! §2.11, an extension of B1's `component_power`).
//!
//! Turn off stops Mailpit (only the program at this install's
//! `mailpit\mailpit.exe`) and disables the Start with Windows task, after
//! writing what it found to `<work>\extra-components\mailpit-power.json`.
//! Nothing is deleted. Turn back on puts it back: the task is enabled again
//! if it was enabled, and Mailpit is started again if it was running. An
//! interrupted run is finished by repeating the same command.
//!
//! Administrator rights are needed only when the task is involved.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::check::holder_words;
use super::control;
use super::env::{Env, LiveEnv};
use super::layout::{self, MailpitJson};
use super::task;
use super::{ensure_no_open_change, gate, Common};
use crate::component_power::{PowerReport, PowerState};
use crate::error::{MigrateError, Result};

pub const ID: &str = "mailpit";
const NAME: &str = "Mailpit";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailpitPower {
    pub xampp_root: PathBuf,
    pub state: PowerState,
    /// Mailpit was running when it was turned off.
    pub was_running: bool,
    /// The Start with Windows task this app registered, if it was there.
    pub task_name: Option<String>,
    /// The task was enabled before Turn off.
    pub task_was_enabled: bool,
    pub time: String,
}

pub fn record_path(work: &Path) -> PathBuf {
    crate::component_power::journal_path(work, ID)
}

/// Missing is `None`; present but unreadable is an error, never "not off".
pub fn load_record(work: &Path) -> Result<Option<MailpitPower>> {
    match std::fs::read(record_path(work)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| {
            MigrateError::GateBlocked(
                "the Turn off record mailpit-power.json in the work folder is unreadable; preserve it and \
                 restore a readable copy before turning Mailpit off or on"
                    .into(),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn save_record(work: &Path, r: &mut MailpitPower, state: PowerState) -> Result<()> {
    r.state = state;
    r.time = chrono::Utc::now().to_rfc3339();
    let path = record_path(work);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(r)?)?;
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

fn installed(root: &Path) -> Result<MailpitJson> {
    layout::load_json(root)?.ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "Mailpit isn't set up in {}, so there's nothing to turn off or on",
            root.display()
        ))
    })
}

/// The task, when it is registered under the recorded name and runs this
/// install's `mailpit.exe`: `(name, enabled)`.
fn our_task(env: &dyn Env, root: &Path, json: &MailpitJson) -> Result<Option<(String, bool)>> {
    let Some(name) = &json.task_name else {
        return Ok(None);
    };
    Ok(match env.tasks().query(name)? {
        Some(info) if task::is_ours(&info, root) => Some((name.clone(), info.enabled)),
        _ => None,
    })
}

/// The `component_power` check's state for Mailpit, for the page.
pub fn check_state(work: &Path) -> Option<PowerState> {
    load_record(work).ok().flatten().map(|r| r.state)
}

pub fn run_turn_off(c: &Common) -> Result<PowerReport> {
    turn_off_with(&LiveEnv::new(c.work_root), c)
}

pub fn run_turn_on(c: &Common) -> Result<PowerReport> {
    turn_on_with(&LiveEnv::new(c.work_root), c)
}

fn report(changed: bool, message: String, state: Option<PowerState>) -> PowerReport {
    PowerReport {
        id: ID.into(),
        name: NAME.into(),
        changed,
        message,
        services: Vec::new(),
        autostart_changed: false,
        state,
    }
}

pub fn turn_off_with(env: &dyn Env, c: &Common) -> Result<PowerReport> {
    let g = gate(c, "Turning off Mailpit")?;
    let root = g.root.clone();
    let work = c.work_root;
    ensure_no_open_change(work)?;
    let json = installed(&root)?;
    let exe = layout::exe(&root);
    let mut record = match load_record(work)? {
        Some(r) if r.state == PowerState::Off && same_root(&r.xampp_root, &root) => {
            return Ok(report(
                false,
                "Mailpit is already turned off.".into(),
                Some(PowerState::Off),
            ));
        }
        Some(r) if r.state != PowerState::On => {
            if !same_root(&r.xampp_root, &root) {
                return Err(MigrateError::GateBlocked(format!(
                    "Mailpit was turned off in {}, not {}; turn it back on there first",
                    r.xampp_root.display(),
                    root.display()
                )));
            }
            r
        }
        _ => {
            let task = our_task(env, &root, &json)?;
            MailpitPower {
                xampp_root: root.clone(),
                state: PowerState::TurningOff,
                was_running: !env.processes().find(&exe)?.is_empty(),
                task_name: task.as_ref().map(|(n, _)| n.clone()),
                task_was_enabled: task.as_ref().is_some_and(|(_, e)| *e),
                time: String::new(),
            }
        }
    };
    if record.task_name.is_some() {
        env.require_elevated("Turning off Mailpit")?;
    }
    env.claim_install(&root, work)?;
    // Before the first change.
    save_record(work, &mut record, PowerState::TurningOff)?;
    env.checkpoint("power_off_recorded")?;

    crate::jobs::report_progress("Stopping Mailpit");
    control::stop_mailpit(env, &root, record.task_name.as_deref())?;
    let _ = std::fs::remove_file(crate::module_process::record_path(work, layout::MODULE_ID));
    env.checkpoint("power_off_stopped")?;
    if let Some(name) = &record.task_name {
        if our_task(env, &root, &json)?.is_some() {
            crate::jobs::report_progress("Turning off Start with Windows");
            env.tasks().set_enabled(name, false)?;
        }
    }
    save_record(work, &mut record, PowerState::Off)?;

    let mut message = String::from("Mailpit is stopped");
    if record.task_name.is_some() && record.task_was_enabled {
        message.push_str(" and its Start with Windows task is disabled");
    }
    message.push_str(". Nothing was deleted. Turn back on puts it back as it was.");
    Ok(report(true, message, Some(PowerState::Off)))
}

pub fn turn_on_with(env: &dyn Env, c: &Common) -> Result<PowerReport> {
    let g = gate(c, "Turning Mailpit back on")?;
    let root = g.root.clone();
    let work = c.work_root;
    ensure_no_open_change(work)?;
    let json = installed(&root)?;
    let Some(mut record) = load_record(work)?.filter(|r| r.state != PowerState::On) else {
        return Ok(report(
            false,
            "Mailpit has no Turn off record in this work folder. If it was turned off from another work folder, choose that folder in Settings and turn it back on there."
                .into(),
            None,
        ));
    };
    if !same_root(&record.xampp_root, &root) {
        return Err(MigrateError::GateBlocked(format!(
            "Mailpit was turned off in {}, not {}; turn it back on there",
            record.xampp_root.display(),
            root.display()
        )));
    }
    if record.task_name.is_some() && record.task_was_enabled {
        env.require_elevated("Turning Mailpit back on")?;
    }
    env.claim_install(&root, work)?;
    save_record(work, &mut record, PowerState::TurningOn)?;
    env.checkpoint("power_on_recorded")?;

    let mut message = String::from("Mailpit is back on");
    if record.task_was_enabled && our_task(env, &root, &json)?.is_some() {
        if let Some(name) = &record.task_name {
            crate::jobs::report_progress("Turning Start with Windows back on");
            env.tasks().set_enabled(name, true)?;
            message.push_str("; Start with Windows is on again");
        }
    }
    if record.was_running {
        let exe = layout::exe(&root);
        if env.processes().find(&exe)?.is_empty() {
            let ports = json.ports();
            for port in [ports.smtp, ports.http] {
                if let Some(who) = holder_words(&env.probe().holder(port)) {
                    return Err(MigrateError::GateBlocked(format!(
                        "port {port} is held by {who}, so Mailpit can't start. Stop that program, then \
                         turn Mailpit back on again."
                    )));
                }
            }
            crate::jobs::report_progress("Starting Mailpit");
            control::start_running(env, &root, work, &json)?;
        }
        message.push_str(" and running");
    }
    message.push('.');
    save_record(work, &mut record, PowerState::On)?;
    Ok(report(true, message, Some(PowerState::On)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailpit_update::env::fake::FakeEnv;
    use crate::mailpit_update::layout::Ports;
    use crate::mailpit_update::task::TaskScheduler;

    struct F {
        base: PathBuf,
        root: PathBuf,
        work: PathBuf,
        typed: String,
        env: FakeEnv,
    }

    impl F {
        fn new(running: bool, with_task: bool) -> Self {
            let base =
                std::env::temp_dir().join(format!("xt-mppow-{:016x}", rand::random::<u64>()));
            let root = base.join("xampp");
            let work = base.join("work");
            for d in ["apache", "htdocs", "mysql", "php"] {
                std::fs::create_dir_all(root.join(d)).unwrap();
            }
            std::fs::create_dir_all(layout::dir(&root)).unwrap();
            std::fs::create_dir_all(&work).unwrap();
            std::fs::write(layout::exe(&root), b"MZ").unwrap();
            let json = MailpitJson {
                schema: layout::SCHEMA,
                version: "1.34.0".into(),
                sha256: "a".repeat(64),
                exe_sha256: "b".repeat(64),
                args: layout::install_args(&root, Ports::default()),
                smtp_port: 25,
                http_port: 8025,
                task_name: with_task.then(|| task::TASK_NAME.to_owned()),
                mercury_turned_off_by_setup: false,
                mercury_was_running: false,
                files: vec![],
                root_files: vec![],
                installed_at: "now".into(),
            };
            layout::save_json(&root, &json).unwrap();
            let env = FakeEnv::new(&root, false, false);
            if running {
                env.procs.add(&layout::exe(&root));
            }
            if with_task {
                env.tasks.put(
                    task::TASK_NAME,
                    &layout::exe(&root).display().to_string(),
                    &layout::args_line(&json.args),
                );
            }
            Self {
                typed: root.display().to_string(),
                base,
                root,
                work,
                env,
            }
        }

        fn common(&self) -> Common<'_> {
            Common {
                xampp_root: Some(&self.root),
                work_root: &self.work,
                typed_root: &self.typed,
                allow_production_writes: true,
            }
        }

        fn running(&self) -> usize {
            self.env.procs.count(&layout::exe(&self.root))
        }

        fn task_enabled(&self) -> Option<bool> {
            self.env
                .tasks
                .tasks
                .borrow()
                .get(task::TASK_NAME)
                .map(|t| t.enabled)
        }
    }

    impl Drop for F {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn turn_off_stops_mailpit_and_disables_the_task_then_turn_on_restores_both() {
        let f = F::new(true, true);
        let off = turn_off_with(&f.env, &f.common()).unwrap();
        assert!(off.changed && off.state == Some(PowerState::Off));
        assert_eq!(f.running(), 0);
        assert_eq!(f.task_enabled(), Some(false));
        let record = load_record(&f.work).unwrap().unwrap();
        assert!(record.was_running && record.task_was_enabled);
        assert_eq!(check_state(&f.work), Some(PowerState::Off));
        // Nothing was deleted.
        assert!(layout::exe(&f.root).is_file() && layout::json_path(&f.root).is_file());
        // Again: nothing to do.
        assert!(!turn_off_with(&f.env, &f.common()).unwrap().changed);

        let on = turn_on_with(&f.env, &f.common()).unwrap();
        assert!(on.changed && on.state == Some(PowerState::On));
        assert_eq!(f.task_enabled(), Some(true));
        assert_eq!(f.running(), 1);
        assert!(on.message.contains("running"));
        // Nothing left to turn on.
        assert!(!turn_on_with(&f.env, &f.common()).unwrap().changed);
    }

    #[test]
    fn a_task_that_was_already_disabled_stays_disabled_and_a_stopped_mailpit_stays_stopped() {
        let f = F::new(false, true);
        f.env.tasks.set_enabled(task::TASK_NAME, false).unwrap();
        turn_off_with(&f.env, &f.common()).unwrap();
        turn_on_with(&f.env, &f.common()).unwrap();
        assert_eq!(f.task_enabled(), Some(false));
        assert_eq!(f.running(), 0);
    }

    #[test]
    fn without_a_task_no_administrator_rights_are_asked_for() {
        let f = F::new(true, false);
        f.env.elevated.set(false);
        turn_off_with(&f.env, &f.common()).unwrap();
        assert_eq!(f.running(), 0);
        turn_on_with(&f.env, &f.common()).unwrap();
        assert_eq!(f.running(), 1);
        assert!(f.env.elevation_asked.borrow().is_empty());
    }

    #[test]
    fn with_a_task_and_no_administrator_rights_nothing_changes() {
        let f = F::new(true, true);
        f.env.elevated.set(false);
        let e = turn_off_with(&f.env, &f.common()).unwrap_err().to_string();
        assert!(e.contains("administrator"), "{e}");
        assert_eq!(f.running(), 1);
        assert_eq!(f.task_enabled(), Some(true));
        assert!(load_record(&f.work).unwrap().is_none());
    }

    #[test]
    fn an_interrupted_turn_off_is_finished_by_repeating_it() {
        let f = F::new(true, true);
        *f.env.fail_at.borrow_mut() = Some("power_off_stopped".into());
        assert!(turn_off_with(&f.env, &f.common()).is_err());
        assert_eq!(check_state(&f.work), Some(PowerState::TurningOff));
        assert_eq!(f.running(), 0);
        assert_eq!(f.task_enabled(), Some(true));
        *f.env.fail_at.borrow_mut() = None;
        let r = turn_off_with(&f.env, &f.common()).unwrap();
        assert!(r.changed);
        assert_eq!(f.task_enabled(), Some(false));
        // The first run's "it was running" is remembered.
        assert!(load_record(&f.work).unwrap().unwrap().was_running);
    }

    #[test]
    fn turn_on_refuses_when_another_program_took_the_port() {
        let f = F::new(true, false);
        turn_off_with(&f.env, &f.common()).unwrap();
        f.env
            .others
            .borrow_mut()
            .insert(25, (4242, PathBuf::from(r"C:\Other\mail.exe")));
        let e = turn_on_with(&f.env, &f.common()).unwrap_err().to_string();
        assert!(e.contains("port 25") && e.contains("4242"), "{e}");
        assert_eq!(f.running(), 0);
        assert_eq!(check_state(&f.work), Some(PowerState::TurningOn));
        f.env.others.borrow_mut().clear();
        turn_on_with(&f.env, &f.common()).unwrap();
        assert_eq!(f.running(), 1);
    }

    #[test]
    fn mailpit_that_isnt_set_up_or_a_change_in_progress_refuses() {
        let f = F::new(false, false);
        std::fs::remove_file(layout::json_path(&f.root)).unwrap();
        assert!(turn_off_with(&f.env, &f.common())
            .unwrap_err()
            .to_string()
            .contains("isn't set up"));
        let f = F::new(false, false);
        let mut j = super::super::journal::Journal::new(
            super::super::journal::Operation::Setup,
            &f.root,
            "1.34.0",
            25,
            8025,
        );
        j.save(&f.work).unwrap();
        assert!(turn_off_with(&f.env, &f.common())
            .unwrap_err()
            .to_string()
            .contains("interrupted"));
    }
}
