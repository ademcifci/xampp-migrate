//! Update Mailpit to a newer pinned release, and finalize
//! (docs/SERVERS_AND_MAILPIT_PLAN.md §2.8).
//!
//! Everything that can refuse is checked before anything changes. Then, with
//! the journal saved after each step (the step names the last one finished):
//! 1. `update_started`: the journal;
//! 2. `incoming_ready`: the new files copied to `mailpit-incoming-<ver>`,
//!    with an updated `mailpit.json`;
//! 3. `old_stopped`: the old Mailpit stopped (task, detached, or not running);
//! 4. `swapped`: `mailpit\` renamed to `mailpit-previous-<old>`, the incoming
//!    folder renamed into place;
//! 5. `moved`: a copy of the database files kept in the previous folder, then
//!    `data\` and `logs\` MOVED (same drive, so messages are kept, not
//!    copied) into the new folder, and the `.bat` files rewritten only when
//!    their content changes and they are still exactly what an earlier
//!    release wrote;
//! 6. `restarted`: started again if it was running, and checked (version,
//!    ports, and no messages lost);
//! 7. `done`.
//!
//! A failure at any step puts the old Mailpit back (judging by what is on
//! disk): the new one is stopped, `data\`, `logs\` and the database copy go
//! back, the new folder is set aside as `mailpit-failed-<time>`, and the old
//! one is started again if it was running. Nothing is deleted.
//!
//! The task's action path and arguments don't change, so the task is left
//! alone. `mailpit.json` is rewritten into the new folder (version and
//! hashes); the old one stays in the previous folder.
//!
//! Finalize keeps or deletes `mailpit-previous-*`.
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::check::{self, TestStart};
use super::control;
use super::env::{Env, LiveEnv};
use super::journal::{Journal, Operation, Step};
use super::layout::{self, MailpitJson};
use super::release::{self, LiveNet, MailpitExtract, MailpitRelease, Net};
use super::setup::RollbackReport;
use super::{gate, Common};
use crate::component_version::ComponentVersion;
use crate::error::{MigrateError, Result};

const RENAME_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
const FILE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
const SPARE_BYTES: u64 = 64 << 20;
/// Where the database files are copied to inside the previous folder.
pub const DB_BACKUP_DIR: &str = "data.before-update";

pub struct UpdateOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    /// A pinned version, such as `1.35.0`.
    pub version: &'a str,
    /// Roll back straight away when a step fails (on by default).
    pub auto_rollback: bool,
    pub typed_root: &'a str,
    pub allow_production_writes: bool,
    /// Tests only: accept the version Mailpit already has, to prove the
    /// steps without a newer release.
    pub allow_same_version: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum UpdateOutcome {
    Done,
    /// Failed, and the old Mailpit is back.
    RolledBack {
        reason: String,
    },
    /// Failed and not rolled back: run `mailpit recover`.
    NeedsRollback {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateReport {
    pub from_version: String,
    pub version: String,
    pub outcome: UpdateOutcome,
    pub was_running: bool,
    pub messages_before: Option<u64>,
    pub messages_after: Option<u64>,
    /// Where the old Mailpit is kept until Finalize.
    pub previous_dir: Option<PathBuf>,
    pub test_start: Option<TestStart>,
    pub rollback: Option<RollbackReport>,
    pub warnings: Vec<String>,
    pub journal: Journal,
}

struct Gathered {
    json: MailpitJson,
    release: MailpitRelease,
    staged: MailpitExtract,
    test: TestStart,
    was_running: bool,
    has_task: bool,
    /// (name, path, content an earlier release wrote, content now).
    bat_rewrites: Vec<(String, PathBuf, Vec<u8>, Vec<u8>)>,
    warnings: Vec<String>,
}

pub fn previous_dir(root: &Path, from: &str) -> PathBuf {
    root.join(format!("{}{from}", layout::PREVIOUS_PREFIX))
}

/// The newest pinned release that is strictly newer than the installed
/// Mailpit, or None. Reads only the installed `mailpit.json` and the pins.
pub fn available_update(root: &Path, work: &Path) -> Option<MailpitRelease> {
    let json = layout::load_json(root).ok().flatten()?;
    let installed = ComponentVersion::parse_release(&layout::normalize_version(&json.version))?;
    release::load_pinned(work)
        .into_iter()
        .filter_map(|r| ComponentVersion::parse_release(&r.version).map(|v| (v, r)))
        .filter(|(v, _)| *v > installed)
        .max_by_key(|(v, _)| *v)
        .map(|(_, r)| r)
}

pub fn run_update(opts: UpdateOptions) -> Result<UpdateReport> {
    update_with(&LiveEnv::new(opts.work_root), &LiveNet, &opts)
}

pub fn update_with(env: &dyn Env, net: &dyn Net, opts: &UpdateOptions) -> Result<UpdateReport> {
    let common = Common {
        xampp_root: opts.xampp_root,
        work_root: opts.work_root,
        typed_root: opts.typed_root,
        allow_production_writes: opts.allow_production_writes,
    };
    let g = gate(&common, "Updating Mailpit")?;
    let root = g.root.clone();
    let work = opts.work_root;
    super::ensure_no_open_change(work)?;
    let gathered = gather(env, net, &root, work, opts)?;
    env.claim_install(&root, work)?;
    if gathered.has_task {
        env.require_elevated("Updating Mailpit")?;
    }
    run_steps(env, &root, work, opts, gathered)
}

// ---- the gates ------------------------------------------------------------------

/// A `.bat` file to rewrite: its name, path, the bytes now and the bytes to write.
type BatRewrite = (String, PathBuf, Vec<u8>, Vec<u8>);

fn bat_plan(root: &Path, old: &MailpitJson) -> Result<(Vec<BatRewrite>, Vec<String>)> {
    let ports = old.ports();
    let mut rewrites = Vec::new();
    let mut warnings = Vec::new();
    for name in &old.root_files {
        let (then, now) = match name.as_str() {
            layout::START_BAT => (
                layout::start_bat_for(root, &old.args),
                layout::start_bat(root, ports),
            ),
            layout::STOP_BAT => (layout::stop_bat(root), layout::stop_bat(root)),
            _ => continue,
        };
        if then == now {
            continue;
        }
        let path = root.join(name);
        match std::fs::read(&path) {
            Ok(bytes) if bytes == then => rewrites.push((name.clone(), path, then, now)),
            Ok(bytes) if bytes == now => {}
            Ok(_) => warnings.push(format!(
                "{name} was changed since it was written, so it was left alone."
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(MigrateError::io_at(&path, &e)),
        }
    }
    Ok((rewrites, warnings))
}

fn gather(
    env: &dyn Env,
    net: &dyn Net,
    root: &Path,
    work: &Path,
    opts: &UpdateOptions,
) -> Result<Gathered> {
    layout::check_bat_safe(root)?;
    let json = layout::load_json(root)?.ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "Mailpit isn't set up in {} by XAMPP Toolbox, so there's nothing to update. Nothing was changed.",
            root.display()
        ))
    })?;
    let exe = layout::exe(root);
    if !exe.is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "{} is missing. Set Mailpit up again. Nothing was changed.",
            exe.display()
        )));
    }
    let release = release::find_pinned(work, opts.version).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "Mailpit {} isn't pinned yet. Run `mailpit release pin {} --approve` first. Nothing was changed.",
            opts.version, opts.version
        ))
    })?;
    let (from, to) = (
        ComponentVersion::parse_release(&layout::normalize_version(&json.version)),
        ComponentVersion::parse_release(&release.version),
    );
    let same = layout::normalize_version(&json.version) == release.version;
    let newer = match (from, to) {
        (Some(f), Some(t)) => t > f,
        _ if same && opts.allow_same_version => false,
        _ => {
            return Err(MigrateError::GateBlocked(format!(
                "I can't tell whether Mailpit {} is newer than {}. Nothing was changed.",
                json.version, release.version
            )))
        }
    };
    if !newer && !(same && opts.allow_same_version) {
        return Err(MigrateError::GateBlocked(format!(
            "Mailpit {} is installed, and {} isn't newer. Nothing was changed.",
            json.version, release.version
        )));
    }
    let previous = previous_dir(root, &layout::normalize_version(&json.version));
    let incoming = layout::incoming_dir(root, &release.version);
    for left in [&previous, &incoming] {
        if left.exists() {
            return Err(MigrateError::GateBlocked(format!(
                "{} is left over from an earlier update. Finalize it (`mailpit finalize --delete-old`) or \
                 move it away, then try again. Nothing was changed.",
                left.display()
            )));
        }
    }
    let (bat_rewrites, warnings) = bat_plan(root, &json)?;
    let task_ours = match &json.task_name {
        Some(name) => matches!(
            env.tasks().query(name),
            Ok(Some(info)) if super::task::is_ours(&info, root)
        ),
        None => false,
    };
    let was_running = !env.processes().find(&exe)?.is_empty();

    let staged = release::extract_pinned(net, work, &release)?;
    let exe_size = std::fs::metadata(&staged.exe)?.len();
    crate::disk::require_free_space(
        root,
        exe_size.saturating_mul(2).saturating_add(SPARE_BYTES),
        "Mailpit",
    )?;
    let test = check::test_start(env, work, &staged.exe, &release.version)?;
    Ok(Gathered {
        json,
        release,
        staged,
        test,
        was_running,
        has_task: task_ours,
        bat_rewrites,
        warnings,
    })
}

// ---- the steps -------------------------------------------------------------------

fn run_steps(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    opts: &UpdateOptions,
    g: Gathered,
) -> Result<UpdateReport> {
    let from = layout::normalize_version(&g.json.version);
    let previous = previous_dir(root, &from);
    let mut j = Journal::new(
        Operation::Update,
        root,
        &g.release.version,
        g.json.smtp_port,
        g.json.http_port,
    );
    j.from_version = Some(from.clone());
    j.previous_dir = Some(previous.clone());
    j.was_running = g.was_running;
    j.start_with_windows = g.has_task;
    j.task_name = g
        .json
        .task_name
        .clone()
        .unwrap_or_else(|| super::task::TASK_NAME.to_owned());
    // Before the first change.
    j.save(work)?;

    let mut counts: (Option<u64>, Option<u64>) = (None, None);
    let stepped = steps(env, root, work, &g, &mut j, &mut counts);
    let mut report = UpdateReport {
        from_version: from,
        version: g.release.version.clone(),
        outcome: UpdateOutcome::Done,
        was_running: g.was_running,
        messages_before: counts.0,
        messages_after: counts.1,
        previous_dir: Some(previous),
        test_start: Some(g.test.clone()),
        rollback: None,
        warnings: g.warnings.clone(),
        journal: j.clone(),
    };
    match stepped {
        Ok(()) => {
            report.journal = j;
            Ok(report)
        }
        Err(e) => {
            let reason = e.to_string();
            j.error = Some(reason.clone());
            let _ = j.save(work);
            if !opts.auto_rollback {
                report.outcome = UpdateOutcome::NeedsRollback { reason };
                report.journal = j;
                return Ok(report);
            }
            crate::jobs::report_progress("Something failed; putting the old Mailpit back");
            match rollback_with(env, &mut j, work) {
                Ok(r) => {
                    report.outcome = UpdateOutcome::RolledBack { reason };
                    report.rollback = Some(r);
                    report.previous_dir = None;
                }
                Err(rollback_error) => {
                    report.outcome = UpdateOutcome::NeedsRollback {
                        reason: format!(
                            "{reason}. The rollback didn't finish either: {rollback_error}"
                        ),
                    };
                }
            }
            report.journal = j;
            Ok(report)
        }
    }
}

fn steps(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    g: &Gathered,
    j: &mut Journal,
    counts: &mut (Option<u64>, Option<u64>),
) -> Result<()> {
    let dir = layout::dir(root);
    let previous = j
        .previous_dir
        .clone()
        .ok_or_else(|| MigrateError::Other("the journal has no previous folder".into()))?;
    let incoming = layout::incoming_dir(root, &g.release.version);
    env.checkpoint("update_started")?;

    // 2. The new files.
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Preparing the new Mailpit");
    prepare_incoming(root, g, &incoming)?;
    j.set(work, Step::IncomingReady)?;
    env.checkpoint("update_incoming")?;

    // 3. Stop the old one.
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Stopping Mailpit");
    if g.was_running {
        counts.0 = env.info(g.json.http_port).map(|i| i.messages);
    }
    control::stop_mailpit(env, root, g.json.task_name.as_deref())?;
    let _ = std::fs::remove_file(crate::module_process::record_path(work, layout::MODULE_ID));
    j.set(work, Step::OldStopped)?;
    env.checkpoint("update_stopped")?;

    // 4. Swap the folders.
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Putting the new Mailpit in place");
    crate::component_swap::rename_with_retry(&dir, &previous, RENAME_TIMEOUT)?;
    env.checkpoint("update_between_renames")?;
    crate::component_swap::rename_with_retry(&incoming, &dir, RENAME_TIMEOUT)?;
    j.set(work, Step::Swapped)?;
    env.checkpoint("update_swapped")?;

    // 5. Messages and logs move across.
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Moving the messages and logs across");
    backup_database(env, &previous, j, work)?;
    for sub in ["data", "logs"] {
        move_or_make(&previous.join(sub), &dir.join(sub))?;
    }
    for (name, path, _then, now) in &g.bat_rewrites {
        j.bats_rewritten.push(name.clone());
        j.save(work)?;
        crate::safety_io::atomic_write(path, now)?;
    }
    j.set(work, Step::Moved)?;
    env.checkpoint("update_moved")?;

    // 6. Start it again, and check.
    let new_json = layout::load_json(root)?
        .ok_or_else(|| MigrateError::Other("the new mailpit.json wasn't written".into()))?;
    if g.was_running {
        crate::jobs::check_cancelled()?;
        crate::jobs::report_progress("Starting the new Mailpit");
        let info = control::start_running(env, root, work, &new_json)?;
        if info.version != g.release.version {
            return Err(MigrateError::GateBlocked(format!(
                "Mailpit says it is version {}, but the pinned release is {}",
                info.version, g.release.version
            )));
        }
        counts.1 = Some(info.messages);
        if let Some(before) = counts.0 {
            if info.messages < before {
                return Err(MigrateError::GateBlocked(format!(
                    "Mailpit holds {} messages after the update, but held {before} before it",
                    info.messages
                )));
            }
        }
    } else if crate::hash::sha256_file(&layout::exe(root))? != new_json.exe_sha256 {
        return Err(MigrateError::GateBlocked(
            "the new mailpit.exe isn't the file that was checked".into(),
        ));
    }
    j.set(work, Step::Restarted)?;
    env.checkpoint("update_restarted")?;

    j.set(work, Step::Done)?;
    Ok(())
}

/// The new files, plus `mailpit.json` updated for them, in the incoming
/// folder (no `data` or `logs`: those are moved in later).
fn prepare_incoming(root: &Path, g: &Gathered, incoming: &Path) -> Result<()> {
    crate::component_swap::create_dir_all_with_retry(incoming, FILE_TIMEOUT)?;
    let mut files: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&g.staged.dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let target = if name.eq_ignore_ascii_case(layout::EXE_NAME) {
            layout::EXE_NAME.to_owned()
        } else {
            name
        };
        let dest = incoming.join(&target);
        crate::component_swap::copy_with_retry(&entry.path(), &dest, FILE_TIMEOUT)?;
        if crate::hash::sha256_file(&dest)? != crate::hash::sha256_file(&entry.path())? {
            return Err(MigrateError::GateBlocked(format!(
                "{target} changed while it was copied; nothing was installed"
            )));
        }
        files.push(target);
    }
    files.sort();
    files.push(layout::JSON_NAME.to_owned());
    let mut json = g.json.clone();
    json.version = g.release.version.clone();
    json.sha256 = g.release.sha256.clone();
    json.exe_sha256 = crate::hash::sha256_file(&incoming.join(layout::EXE_NAME))?;
    json.args = layout::install_args(root, g.json.ports());
    json.files = files;
    json.installed_at = chrono::Local::now().to_rfc3339();
    crate::safety_io::atomic_write(
        &incoming.join(layout::JSON_NAME),
        &serde_json::to_vec_pretty(&json)?,
    )?;
    Ok(())
}

/// Keeps a copy of the database files in the previous folder, so a rollback
/// can put the old version's database back exactly as it was (a newer Mailpit
/// may change the database's layout).
fn backup_database(env: &dyn Env, previous: &Path, j: &mut Journal, work: &Path) -> Result<()> {
    let data = previous.join("data");
    if !data.is_dir() {
        return Ok(());
    }
    let backup = previous.join(DB_BACKUP_DIR);
    if backup.exists() {
        return Err(MigrateError::GateBlocked(format!(
            "{} already exists; move it aside before updating Mailpit.",
            backup.display()
        )));
    }
    crate::component_swap::create_dir_all_with_retry(&backup, FILE_TIMEOUT)?;
    for entry in std::fs::read_dir(&data)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            crate::component_swap::copy_with_retry(
                &entry.path(),
                &backup.join(entry.file_name()),
                FILE_TIMEOUT,
            )?;
            env.checkpoint("update_backup_copy")?;
        }
    }
    j.data_backed_up = true;
    j.save(work)?;
    Ok(())
}

/// Moves a folder (a rename on the same drive); makes an empty one when
/// there was none.
fn move_or_make(from: &Path, to: &Path) -> Result<()> {
    if from.is_dir() {
        crate::component_swap::rename_with_retry(from, to, RENAME_TIMEOUT)
    } else {
        crate::component_swap::create_dir_all_with_retry(to, FILE_TIMEOUT)
    }
}

// ---- rollback ----------------------------------------------------------------------

/// Puts the old Mailpit back, judging by what is on disk and not by the
/// journal alone. Nothing is deleted except the database copy this update
/// made. Closes the journal when everything is back; otherwise leaves it open
/// and says what is left.
pub fn rollback_with(env: &dyn Env, j: &mut Journal, work: &Path) -> Result<RollbackReport> {
    crate::jobs::uncancellable(|| rollback_steps(env, j, work))
}

fn rollback_steps(env: &dyn Env, j: &mut Journal, work: &Path) -> Result<RollbackReport> {
    let root = j.xampp_root.clone();
    let dir = layout::dir(&root);
    let mut report = RollbackReport::default();
    let previous = j.previous_dir.clone();
    let incoming = layout::incoming_dir(&root, &j.version);

    // 1. Stop whatever runs from `mailpit\` (the new one, if it started).
    match control::stop_mailpit(env, &root, Some(&j.task_name)) {
        Ok(true) => report.restored.push("Mailpit was stopped.".into()),
        Ok(false) => {}
        Err(e) => report
            .problems
            .push(format!("Mailpit couldn't be stopped: {e}")),
    }

    if report.problems.is_empty() {
        if let Some(previous) = previous.as_ref().filter(|p| p.is_dir()) {
            put_old_back(&root, &dir, previous, &mut report);
            if report.problems.is_empty() {
                env.checkpoint("rollback_old_renamed")?;
            }
        }
        if report.problems.is_empty()
            && j.data_backed_up
            && !previous.as_ref().is_some_and(|p| p.is_dir())
        {
            restore_database(env, &root, &dir, &mut report)?;
        }
        if incoming.exists() {
            let to = super::unused_name(&root, layout::FAILED_PREFIX, "-incoming");
            match crate::component_swap::rename_with_retry(&incoming, &to, RENAME_TIMEOUT) {
                Ok(()) => {
                    report.restored.push(format!(
                        "The unfinished copy was moved to {} (nothing was deleted).",
                        to.display()
                    ));
                    report.failed_dirs.push(to);
                }
                Err(e) => report.problems.push(format!(
                    "{} couldn't be moved aside: {e}",
                    incoming.display()
                )),
            }
        }
        j.failed_dir = report.failed_dirs.first().cloned();
    }

    // 2. The `.bat` files, when they are still what the update wrote.
    if report.problems.is_empty() && !j.bats_rewritten.is_empty() {
        if let Ok(Some(old)) = layout::load_json(&root) {
            let ports = old.ports();
            for name in &j.bats_rewritten {
                if name != layout::START_BAT {
                    continue;
                }
                let path = root.join(name);
                let now = layout::start_bat(&root, ports);
                if std::fs::read(&path).ok().as_deref() == Some(now.as_slice()) {
                    match crate::safety_io::atomic_write(
                        &path,
                        &layout::start_bat_for(&root, &old.args),
                    ) {
                        Ok(()) => report
                            .restored
                            .push(format!("{name} was put back as it was.")),
                        Err(e) => report
                            .problems
                            .push(format!("{name} couldn't be put back: {e}")),
                    }
                }
            }
        }
    }

    // 3. Run it again when it was running.
    if report.problems.is_empty() && j.was_running && layout::exe(&root).is_file() {
        match layout::load_json(&root) {
            Ok(Some(old)) => match control::start_running(env, &root, work, &old) {
                Ok(_) => report
                    .restored
                    .push("The old Mailpit is running again.".into()),
                Err(e) => report.restored.push(format!(
                    "The old Mailpit is back but couldn't be started again ({e}). Start it from Components, then Mailpit test mail."
                )),
            },
            _ => report
                .restored
                .push("The old Mailpit is back; start it from Components, then Mailpit test mail.".into()),
        }
    }

    if report.problems.is_empty() {
        j.set(work, Step::RolledBack)?;
        // Once the journal is closed, this snapshot is no longer needed for
        // recovery. Failure to remove it is harmless and leaves it available.
        let backup = dir.join(DB_BACKUP_DIR);
        if j.data_backed_up && backup.is_dir() {
            let _ = crate::component_swap::remove_dir_all_with_retry(&backup, FILE_TIMEOUT);
        }
        Ok(report)
    } else {
        j.error = Some(report.problems.join("; "));
        let _ = j.save(work);
        Err(MigrateError::GateBlocked(format!(
            "{} Run `mailpit recover` again once that is dealt with.",
            report.problems.join(" ")
        )))
    }
}

/// The folder swap undone: messages and logs go back into the previous
/// folder, the new folder is set aside, and the previous folder becomes
/// `mailpit` again.
fn put_old_back(root: &Path, dir: &Path, previous: &Path, report: &mut RollbackReport) {
    let mut problem = |m: String| report.problems.push(m);
    if dir.is_dir() {
        for sub in ["data", "logs"] {
            let (new, old) = (dir.join(sub), previous.join(sub));
            if new.is_dir() && !old.exists() {
                if let Err(e) = crate::component_swap::rename_with_retry(&new, &old, RENAME_TIMEOUT)
                {
                    problem(format!("{} couldn't be moved back: {e}", new.display()));
                    return;
                }
            }
        }
        let failed = super::unused_name(root, layout::FAILED_PREFIX, "");
        match crate::component_swap::rename_with_retry(dir, &failed, RENAME_TIMEOUT) {
            Ok(()) => {
                report.restored.push(format!(
                    "The new mailpit folder was moved to {} (nothing was deleted).",
                    failed.display()
                ));
                report.failed_dirs.push(failed);
            }
            Err(e) => {
                report
                    .problems
                    .push(format!("{} couldn't be moved aside: {e}", dir.display()));
                return;
            }
        }
    }
    if let Err(e) = crate::component_swap::rename_with_retry(previous, dir, RENAME_TIMEOUT) {
        report.problems.push(format!(
            "{} couldn't be put back as mailpit: {e}",
            previous.display()
        ));
        return;
    }
    report
        .restored
        .push("The old Mailpit is back in the mailpit folder.".into());
}

// Keep the snapshot until the journal is closed: a crash during either the
// set-aside or a copy can then repeat the entire restore safely.
fn restore_database(
    env: &dyn Env,
    root: &Path,
    dir: &Path,
    report: &mut RollbackReport,
) -> Result<()> {
    let backup = dir.join(DB_BACKUP_DIR);
    if !backup.is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "The database snapshot {} is missing; rollback cannot finish.",
            backup.display()
        )));
    }
    let result = (|| -> Result<()> {
        std::fs::create_dir_all(dir.join("data"))?;
        // The new version's database files must not sit beside the old
        // database (SQLite would replay a newer `-wal` onto it).
        set_aside_database_files(root, &dir.join("data"), report)?;
        for entry in std::fs::read_dir(&backup)? {
            let entry = entry?;
            crate::component_swap::copy_with_retry(
                &entry.path(),
                &dir.join("data").join(entry.file_name()),
                FILE_TIMEOUT,
            )?;
            env.checkpoint("rollback_database_copy")?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => report
            .restored
            .push("The database was put back as it was before the update.".into()),
        Err(e) => report
            .problems
            .push(format!("The database copy couldn't be put back: {e}")),
    }
    if report.problems.is_empty() {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(report.problems.join(" ")))
    }
}

/// Moves every `mailpit.db*` file (the database, `-wal`, `-shm`, `-journal`)
/// out of `data` into a folder that is kept: `data.after-update` inside the
/// folder rollback set aside, or a fresh `mailpit-failed-<time>-data` when
/// there is none. Nothing is deleted.
fn set_aside_database_files(root: &Path, data: &Path, report: &mut RollbackReport) -> Result<()> {
    let mut strays: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(data)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("mailpit.db") && entry.file_type()?.is_file() {
            strays.push(entry.path());
        }
    }
    if strays.is_empty() {
        return Ok(());
    }
    let aside = match report.failed_dirs.first().filter(|d| d.is_dir()) {
        Some(failed) => failed.join("data.after-update"),
        None => super::unused_name(root, layout::FAILED_PREFIX, "-data"),
    };
    crate::component_swap::create_dir_all_with_retry(&aside, FILE_TIMEOUT)?;
    for path in strays {
        let to = aside.join(path.file_name().unwrap_or_default());
        match crate::component_swap::rename_with_retry(&path, &to, RENAME_TIMEOUT) {
            Ok(()) => report.restored.push(format!(
                "{} was written by the new version, so it was moved to {} (nothing was deleted).",
                path.display(),
                to.display()
            )),
            Err(e) => {
                report
                    .problems
                    .push(format!("{} couldn't be moved aside: {e}", path.display()));
                return Err(e);
            }
        }
    }
    Ok(())
}

// ---- finalize ----------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct FinalizeReport {
    pub message: String,
    pub kept: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
}

pub fn run_finalize(c: &Common, delete_old: bool) -> Result<FinalizeReport> {
    finalize_with(&LiveEnv::new(c.work_root), c, delete_old)
}

/// Keeps or deletes `mailpit-previous-*`. Keeping changes nothing. Deleting
/// ends the way back to the old version; it needs the same authorization as
/// an update and refuses while a program runs from a previous folder.
pub fn finalize_with(env: &dyn Env, c: &Common, delete_old: bool) -> Result<FinalizeReport> {
    let g = gate(c, "Finishing the Mailpit update")?;
    let root = g.root.clone();
    super::ensure_no_open_change(c.work_root)?;
    let dirs = crate::component_swap::previous_dirs(&root, layout::PREVIOUS_PREFIX)?;
    if dirs.is_empty() {
        return Ok(FinalizeReport {
            message: "There's no kept copy of an earlier Mailpit to finish with.".into(),
            kept: Vec::new(),
            deleted: Vec::new(),
        });
    }
    if !delete_old {
        let names: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
        return Ok(FinalizeReport {
            message: format!(
                "The earlier Mailpit is kept in {}. Run finalize with --delete-old to delete it.",
                names.join(", ")
            ),
            kept: dirs,
            deleted: Vec::new(),
        });
    }
    for d in &dirs {
        let exe = d.join(layout::EXE_NAME);
        if !env.processes().find(&exe)?.is_empty() {
            return Err(MigrateError::GateBlocked(format!(
                "a program is running from {}. Stop it first. Nothing was deleted.",
                d.display()
            )));
        }
        let meta = std::fs::symlink_metadata(d)?;
        if meta.file_type().is_symlink() {
            return Err(MigrateError::GateBlocked(format!(
                "{} is a link, so it wasn't deleted",
                d.display()
            )));
        }
    }
    let mut deleted = Vec::new();
    for d in dirs {
        let aside = crate::component_swap::set_aside_for_deletion(&d)?;
        crate::component_swap::close_then_delete(Some(aside), || Ok(()))?;
        deleted.push(d);
    }
    Ok(FinalizeReport {
        message: format!(
            "The earlier Mailpit was deleted ({} folder{}).",
            deleted.len(),
            if deleted.len() == 1 { "" } else { "s" }
        ),
        kept: Vec::new(),
        deleted,
    })
}
