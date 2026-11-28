//! Switch back to Mercury, and Remove Mailpit
//! (docs/SERVERS_AND_MAILPIT_PLAN.md §2.9).
//!
//! Switching back is journalled, in this order: stop Mailpit, remove the task
//! if this app registered it, turn Mercury back on through its own journal
//! (which restores its services and autostart), and check that port 25 no
//! longer greets as Mailpit. `mailpit\` is kept, with its messages. Remove is
//! separate and deletes only what `mailpit.json` lists as ours, and only
//! what it knows how to name; anything else in the folder stops it.
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::check::{self, holder_words};
use super::control;
use super::env::{Env, LiveEnv};
use super::journal::{Journal, Operation, Step};
use super::layout::{self, MailpitJson};
use super::probe;
use super::setup::restore_mercury;
use super::task;
use super::{ensure_no_open_change, gate, Common};
use crate::component_power::PowerState;
use crate::error::{MigrateError, Result};

const FILE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
const MERCURY_WAIT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Serialize)]
pub struct SwitchBackReport {
    pub message: String,
    pub mercury_turned_on: bool,
    pub task_removed: bool,
    pub warnings: Vec<String>,
    pub journal: Journal,
}

fn installed(root: &Path, what: &str) -> Result<MailpitJson> {
    layout::load_json(root)?.ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "Mailpit isn't set up in {}, so there's nothing to {what}",
            root.display()
        ))
    })
}

/// `mailpit switch-back`.
pub fn run_switch_back(c: &Common) -> Result<SwitchBackReport> {
    switch_back_with(&LiveEnv::new(c.work_root), c)
}

pub fn switch_back_with(env: &dyn Env, c: &Common) -> Result<SwitchBackReport> {
    let g = gate(c, "Switching back to Mercury")?;
    let root = g.root.clone();
    let work = c.work_root;
    ensure_no_open_change(work)?;
    let json = installed(&root, "switch back from")?;
    let task_exists = matches!(
        env.tasks().query(json.task_name.as_deref().unwrap_or(task::TASK_NAME)),
        Ok(Some(info)) if task::is_ours(&info, &root)
    );
    if json.mercury_turned_off_by_setup || task_exists {
        env.require_elevated("Switching back to Mercury")?;
    }
    env.claim_install(&root, work)?;
    let mut j = Journal::new(
        Operation::SwitchBack,
        &root,
        &json.version,
        json.smtp_port,
        json.http_port,
    );
    j.start_with_windows = json.task_name.is_some() || task_exists;
    j.mercury.present = root.join("MercuryMail").is_dir();
    j.mercury.we_turned_off = json.mercury_turned_off_by_setup;
    j.mercury.was_running = json.mercury_was_running;
    // Before the first change.
    j.save(work)?;
    let (message, warnings, mercury_turned_on, task_removed) =
        switch_back_steps(env, &root, work, &mut j)?;
    Ok(SwitchBackReport {
        message,
        mercury_turned_on,
        task_removed,
        warnings,
        journal: j,
    })
}

/// Carries an interrupted switch back through to its end (`mailpit recover`).
pub fn finish_switch_back(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    j: &mut Journal,
) -> Result<String> {
    Ok(switch_back_steps(env, root, work, j)?.0)
}

fn switch_back_steps(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    j: &mut Journal,
) -> Result<(String, Vec<String>, bool, bool)> {
    let mut warnings = Vec::new();
    let json = layout::load_json(root)?;
    let task_name = j.task_name.clone();

    // 1. Stop Mailpit.
    crate::jobs::report_progress("Stopping Mailpit");
    control::stop_mailpit(env, root, Some(&task_name))?;
    let _ = std::fs::remove_file(crate::module_process::record_path(work, layout::MODULE_ID));
    if j.step < Step::MailpitStopped {
        j.set(work, Step::MailpitStopped)?;
    }
    env.checkpoint("switch_back_stopped")?;

    // 2. The task, when it is ours.
    let mut task_removed = false;
    if j.step < Step::TaskRemoved {
        crate::jobs::report_progress("Removing the Start with Windows task");
        match task::delete_owned(env.tasks(), &task_name, root) {
            Ok(task::DeleteOutcome::Removed) => task_removed = true,
            Ok(task::DeleteOutcome::Absent) => {}
            Ok(task::DeleteOutcome::Foreign(m)) => warnings.push(m),
            Err(e) => return Err(e),
        }
        j.set(work, Step::TaskRemoved)?;
    }
    env.checkpoint("switch_back_task_removed")?;

    // 3. Mercury, through its own journal.
    crate::jobs::report_progress("Turning Mercury back on");
    let mercury_text = restore_mercury(env, j, root, work)?;
    let mercury_turned_on = mercury_text.is_some();
    if j.step < Step::MercuryOn {
        j.set(work, Step::MercuryOn)?;
    }
    if let Some(mut json) = json {
        json.task_name = None;
        json.mercury_turned_off_by_setup = false;
        layout::save_json(root, &json)?;
    }

    // 4. Port 25 should answer as Mercury again, when it was running before.
    if mercury_turned_on && j.mercury.was_running {
        let ports = super::layout::Ports {
            smtp: j.smtp_port,
            http: j.http_port,
        };
        let answered = check::poll(env, MERCURY_WAIT, || {
            env.probe()
                .banner(ports.smtp)
                .is_some_and(|b| !probe::is_mailpit_banner(&b))
        });
        if !answered {
            let who = holder_words(&env.probe().holder(ports.smtp));
            warnings.push(match who {
                Some(w) => format!(
                    "Port {} is held by {w} and doesn't greet as Mercury yet. Check it in the XAMPP Control Panel.",
                    ports.smtp
                ),
                None => format!(
                    "Nothing answers on port {} yet. Mercury may still be starting; check it in the XAMPP Control Panel.",
                    ports.smtp
                ),
            });
        }
    }
    j.set(work, Step::Done)?;

    let mut message = String::from("Mailpit is stopped");
    if task_removed {
        message.push_str(", it no longer starts with Windows");
    }
    message.push_str(match &mercury_text {
        Some(_) => ", and Mercury is back on.",
        None => ". Mercury wasn't turned off by this set up, so it was left as it is.",
    });
    message.push_str(&format!(
        " Mailpit and its messages are kept in {}; use Remove Mailpit to delete them.",
        layout::dir(root).display()
    ));
    Ok((message, warnings, mercury_turned_on, task_removed))
}

// ---- remove -------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct RemoveReport {
    pub message: String,
    pub deleted: Vec<PathBuf>,
    pub kept: Vec<String>,
    pub journal: Journal,
}

/// The names in a `data` folder that Mailpit's database makes.
fn is_database_file(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "mailpit.db" | "mailpit.db-wal" | "mailpit.db-shm" | "mailpit.db-journal"
    )
}

/// The names in a `logs` folder that Mailpit's log makes.
fn is_log_file(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("mailpit.log")
}

/// Everything in `mailpit\` that is ours, as paths, or the entries that
/// aren't.
fn owned_files(root: &Path, json: &MailpitJson) -> std::result::Result<Vec<PathBuf>, Vec<String>> {
    let dir = layout::dir(root);
    let mut owned = Vec::new();
    let mut unknown = Vec::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(owned);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let is_link = entry.file_type().map(|t| t.is_symlink()).unwrap_or(true);
        if is_link {
            unknown.push(name);
        } else if is_dir && (name == "data" || name == "logs") {
            let want: fn(&str) -> bool = if name == "data" {
                is_database_file
            } else {
                is_log_file
            };
            for inner in std::fs::read_dir(entry.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let inner_name = inner.file_name().to_string_lossy().into_owned();
                let inner_ok = inner.file_type().map(|t| t.is_file()).unwrap_or(false);
                if inner_ok && want(&inner_name) {
                    owned.push(inner.path());
                } else {
                    unknown.push(format!("{name}\\{inner_name}"));
                }
            }
        } else if !is_dir && json.files.iter().any(|f| f.eq_ignore_ascii_case(&name)) {
            owned.push(entry.path());
        } else {
            unknown.push(name);
        }
    }
    if unknown.is_empty() {
        Ok(owned)
    } else {
        unknown.sort();
        Err(unknown)
    }
}

/// `mailpit remove`.
pub fn run_remove(c: &Common) -> Result<RemoveReport> {
    remove_with(&LiveEnv::new(c.work_root), c)
}

pub fn remove_with(env: &dyn Env, c: &Common) -> Result<RemoveReport> {
    let g = gate(c, "Removing Mailpit")?;
    let root = g.root.clone();
    let work = c.work_root;
    ensure_no_open_change(work)?;
    let json = installed(&root, "remove")?;
    if !env.processes().find(&layout::exe(&root))?.is_empty() {
        return Err(MigrateError::GateBlocked(
            "Mailpit is running. Stop it first (`mailpit stop`), then remove it. Nothing was deleted.".into(),
        ));
    }
    // Everything is checked before anything is deleted.
    if let Err(unknown) = owned_files(&root, &json) {
        return Err(MigrateError::GateBlocked(format!(
            "the mailpit folder holds files that aren't Mailpit's own ({}), so nothing was deleted. Move or \
             delete them yourself, or delete the folder by hand.",
            unknown.join(", ")
        )));
    }
    let task_name = json
        .task_name
        .clone()
        .unwrap_or_else(|| task::TASK_NAME.to_owned());
    let task_ours = matches!(
        env.tasks().query(&task_name),
        Ok(Some(info)) if task::is_ours(&info, &root)
    );
    if task_ours {
        env.require_elevated("Removing Mailpit")?;
    }
    env.claim_install(&root, work)?;
    let mut j = Journal::new(
        Operation::Remove,
        &root,
        &json.version,
        json.smtp_port,
        json.http_port,
    );
    j.start_with_windows = task_ours;
    j.task_name = task_name;
    j.save(work)?;
    let (message, deleted, kept) = remove_steps(env, &root, work, &mut j)?;
    Ok(RemoveReport {
        message,
        deleted,
        kept,
        journal: j,
    })
}

/// Carries an interrupted remove through to its end (`mailpit recover`).
pub fn finish_remove(env: &dyn Env, root: &Path, work: &Path, j: &mut Journal) -> Result<String> {
    Ok(remove_steps(env, root, work, j)?.0)
}

fn remove_steps(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    j: &mut Journal,
) -> Result<(String, Vec<PathBuf>, Vec<String>)> {
    let mut deleted = Vec::new();
    let mut kept = Vec::new();
    let dir = layout::dir(root);
    let json = layout::load_json(root)?;

    // The task, when it is ours.
    match task::delete_owned(env.tasks(), &j.task_name, root) {
        Ok(task::DeleteOutcome::Removed | task::DeleteOutcome::Absent) => {}
        Ok(task::DeleteOutcome::Foreign(m)) => kept.push(m),
        Err(e) => return Err(e),
    }
    env.checkpoint("remove_task")?;

    if let Some(json) = &json {
        // The `.bat` files, only when they are exactly what this app wrote.
        let ports = json.ports();
        for name in &json.root_files {
            let path = root.join(name);
            let expected = match name.as_str() {
                layout::START_BAT => layout::start_bat(root, ports),
                layout::STOP_BAT => layout::stop_bat(root),
                _ => continue,
            };
            match std::fs::read(&path) {
                Ok(bytes) if bytes == expected => {
                    crate::component_swap::remove_file_with_retry(&path, FILE_TIMEOUT)?;
                    deleted.push(path);
                }
                Ok(_) => kept.push(format!("{name} was changed since, so it was kept")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(MigrateError::io_at(&path, &e)),
            }
        }
        env.checkpoint("remove_bats")?;
        // Only files that are Mailpit's own.
        let owned = owned_files(root, json).map_err(|unknown| {
            MigrateError::GateBlocked(format!(
                "the mailpit folder holds files that aren't Mailpit's own ({}), so it wasn't deleted",
                unknown.join(", ")
            ))
        })?;
        let json_file = layout::json_path(root);
        for path in owned.into_iter().filter(|p| p != &json_file) {
            crate::component_swap::remove_file_with_retry(&path, FILE_TIMEOUT)?;
            deleted.push(path);
        }
        for sub in ["data", "logs"] {
            let path = dir.join(sub);
            if path.is_dir() {
                std::fs::remove_dir(&path).map_err(|e| MigrateError::io_at(&path, &e))?;
                deleted.push(path);
            }
        }
        env.checkpoint("remove_files")?;
        // `mailpit.json` goes last, so an interrupted remove can still tell
        // what is ours.
        if json_file.is_file() {
            crate::component_swap::remove_file_with_retry(&json_file, FILE_TIMEOUT)?;
            deleted.push(json_file);
        }
    }
    if dir.is_dir() {
        std::fs::remove_dir(&dir).map_err(|e| {
            MigrateError::GateBlocked(format!(
                "{} couldn't be removed ({e}); something else is in it",
                dir.display()
            ))
        })?;
        deleted.push(dir);
    }
    let _ = std::fs::remove_file(crate::module_process::record_path(work, layout::MODULE_ID));
    j.set(work, Step::Done)?;

    let mut message = String::from("Mailpit was removed.");
    let mercury_off = crate::component_power::load_journal(work, "mercury")
        .ok()
        .flatten()
        .is_some_and(|p| p.state == PowerState::Off);
    if mercury_off {
        message.push_str(
            " Mercury is still turned off; run `other turn-on mercury` (or Switch back to Mercury first next time) to use it again.",
        );
    }
    Ok((message, deleted, kept))
}
