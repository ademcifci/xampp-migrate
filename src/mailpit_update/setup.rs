//! Set up Mailpit in place of Mercury, with automatic rollback and crash
//! recovery (docs/SERVERS_AND_MAILPIT_PLAN.md §2.6). Modelled on the Tomcat
//! switch (`tomcat_update::switch`): everything that can refuse is checked
//! before anything changes, the journal is written before the first change
//! and after each step, a failure at any step undoes the earlier ones in
//! reverse order, and an interrupted run is finished or undone from the
//! journal and what is on disk.
//!
//! Steps, in order (the journal's `step` names the last one that finished):
//! 1. `started`: the journal, with how Mercury runs;
//! 2. `mercury_off`: B1's Turn off for Mercury, with its own journal;
//! 3. `installed`: the staged files copied to `mailpit-incoming-<ver>`,
//!    `data` and `logs` made, `mailpit.json` written, the folder renamed to
//!    `mailpit`, the two `.bat` files written;
//! 4. `running`: Mailpit started detached, answering with the pinned version;
//! 5. `verified`: a test message arrives (and, if asked, one sent by PHP);
//! 6. `task_registered`: only with Start with Windows;
//! 7. `done`.
//!
//! A rollback stops Mailpit, removes the task it registered, moves the
//! `mailpit` folder aside to `mailpit-failed-<time>` (nothing is deleted),
//! removes the `.bat` files only when they are byte for byte what this
//! app wrote, and turns Mercury back on through its own journal.
//!
//! No `php.ini` edit is needed: PHP 8.2 on Windows reaches `localhost` over
//! IPv4, where Mailpit listens (R1, docs/SERVERS_AND_MAILPIT_PLAN.md).
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::check::{self, holder_words, TestStart};
use super::control;
use super::env::{Env, LiveEnv};
use super::journal::{self, Journal, MercuryRecord, Operation, Step};
use super::layout::{self, MailpitJson, Ports};
use super::release::{self, LiveNet, MailpitExtract, MailpitRelease, Net};
use super::task;
use super::{gate, gate_for, Common};
use crate::component_power::PowerState;
use crate::error::{MigrateError, Result};
use crate::filezilla_update::verify::PortHolder;

pub use journal::JOURNAL_FILE;

const RENAME_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
const FILE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
const MERCURY_STOP_WAIT: Duration = Duration::from_secs(15);
/// Free space asked for beyond the program's own size.
const SPARE_BYTES: u64 = 64 << 20;
const TEST_SUBJECT: &str = "XAMPP Toolbox test message";
const PHP_TEST_SUBJECT: &str = "XAMPP Toolbox PHP test message";

pub struct SetupOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    /// A pinned version, such as `1.34.0`.
    pub version: &'a str,
    /// Also register the Start with Windows task.
    pub start_with_windows: bool,
    /// Also send a test message through PHP's own `mail()`.
    pub php_test: bool,
    /// Roll back straight away when a step fails (on by default).
    pub auto_rollback: bool,
    /// Mailpit's ports. Always 25 and 8025 except in tests.
    pub ports: Ports,
    /// The install folder typed again to confirm.
    pub typed_root: &'a str,
    pub allow_production_writes: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SetupOutcome {
    Done,
    /// Failed, and everything is back as it was.
    RolledBack {
        reason: String,
    },
    /// Failed and not rolled back (automatic rollback off, or the rollback
    /// failed too): run `mailpit recover`.
    NeedsRollback {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupReport {
    pub version: String,
    pub ports: Ports,
    pub outcome: SetupOutcome,
    /// Where to read mail.
    pub web_address: String,
    pub mercury_turned_off: bool,
    pub task_registered: bool,
    /// `Some(true)` when a test message sent through PHP arrived.
    pub php_test: Option<bool>,
    pub test_start: Option<TestStart>,
    pub rollback: Option<RollbackReport>,
    pub warnings: Vec<String>,
    pub journal: Journal,
}

/// What is true about Mercury before set up begins.
struct MercuryPlan {
    present: bool,
    was_running: bool,
    /// Set up will turn it off (it isn't already off, and has something to
    /// turn off).
    will_turn_off: bool,
    /// It has a Windows service, so turning it off needs administrator
    /// rights.
    has_services: bool,
}

struct Gathered {
    release: MailpitRelease,
    staged: MailpitExtract,
    mercury: MercuryPlan,
    test: TestStart,
    /// (file name, path, contents, to be written). A `.bat` that is already
    /// there and identical isn't ours and isn't written.
    bats: Vec<(&'static str, PathBuf, Vec<u8>, bool)>,
    needs_admin: bool,
}

// ---- the live entry point -----------------------------------------------------

pub fn run_setup(opts: SetupOptions) -> Result<SetupReport> {
    setup_with(&LiveEnv::new(opts.work_root), &LiveNet, &opts)
}

pub fn setup_with(env: &dyn Env, net: &dyn Net, opts: &SetupOptions) -> Result<SetupReport> {
    let common = Common {
        xampp_root: opts.xampp_root,
        work_root: opts.work_root,
        typed_root: opts.typed_root,
        allow_production_writes: opts.allow_production_writes,
    };
    let g = gate(&common, "Setting up Mailpit")?;
    let root = g.root.clone();
    let work = opts.work_root;
    super::ensure_no_open_change(work)?;
    let gathered = gather(env, net, &root, work, opts)?;
    env.claim_install(&root, work)?;
    if gathered.needs_admin {
        env.require_elevated("Setting up Mailpit")?;
    }
    run_setup_steps(env, &root, work, opts, gathered)
}

// ---- the gates ------------------------------------------------------------------

fn under(dir: &Path, exe: &str) -> bool {
    let mut prefix = crate::module_process::identity_key(dir);
    if !prefix.ends_with('\\') {
        prefix.push('\\');
    }
    crate::module_process::identity_key(Path::new(exe)).starts_with(&prefix)
}

fn mercury_plan(env: &dyn Env, root: &Path, work: &Path) -> Result<MercuryPlan> {
    let Some(c) = env.mercury_check(root, work)? else {
        return Ok(MercuryPlan {
            present: false,
            was_running: false,
            will_turn_off: false,
            has_services: false,
        });
    };
    if let Some(exe) = c.control_panel_processes.first() {
        return Err(MigrateError::GateBlocked(format!(
            "Mercury is running from the XAMPP Control Panel ({exe}). Stop it there first, then try again; \
             XAMPP Toolbox doesn't end programs it didn't start. Nothing was changed."
        )));
    }
    if matches!(
        c.power_journal_state,
        Some(PowerState::TurningOff | PowerState::TurningOn)
    ) {
        return Err(MigrateError::GateBlocked(
            "turning Mercury off or back on was interrupted; finish that first (run Turn off or Turn back \
             on again), then try again. Nothing was changed."
                .into(),
        ));
    }
    let already_off = c.power_journal_state == Some(PowerState::Off);
    let has_services = !c.services.is_empty();
    let autostart_on = c.autostart.as_deref().is_some_and(|v| v.trim() != "0");
    Ok(MercuryPlan {
        present: true,
        was_running: c.services.iter().any(|s| s.running == Some(true)),
        will_turn_off: !already_off && (has_services || autostart_on),
        has_services: has_services && !already_off,
    })
}

fn check_ports(env: &dyn Env, root: &Path, ports: Ports, mercury_present: bool) -> Result<()> {
    if ports.smtp == 0 || ports.http == 0 || ports.smtp == ports.http {
        return Err(MigrateError::GateBlocked(
            "Mailpit needs two different ports; nothing was changed".into(),
        ));
    }
    let mercury_dir = root.join("MercuryMail");
    match env.probe().holder(ports.smtp) {
        PortHolder::Nobody => {}
        PortHolder::Unknown => {
            return Err(MigrateError::GateBlocked(format!(
                "port {} couldn't be checked (the list of listening programs couldn't be read), so Mailpit \
                 wasn't set up. Nothing was changed.",
                ports.smtp
            )))
        }
        PortHolder::Programs(list) => {
            let only_mercury = mercury_present
                && list
                    .iter()
                    .all(|p| p.exe.as_deref().is_some_and(|e| under(&mercury_dir, e)));
            if !only_mercury {
                let who = holder_words(&PortHolder::Programs(list)).unwrap_or_default();
                return Err(MigrateError::GateBlocked(format!(
                    "port {} is held by {who}, which isn't Mercury, so setting up Mailpit would not work. Stop \
                     that program, then try again. Nothing was changed.",
                    ports.smtp
                )));
            }
        }
    }
    if let Some(who) = holder_words(&env.probe().holder(ports.http)) {
        return Err(MigrateError::GateBlocked(format!(
            "port {} is held by {who}, so Mailpit couldn't show its web page. Stop that program, then try \
             again. Nothing was changed.",
            ports.http
        )));
    }
    Ok(())
}

/// Every check that can refuse, before anything changes.
fn gather(
    env: &dyn Env,
    net: &dyn Net,
    root: &Path,
    work: &Path,
    opts: &SetupOptions,
) -> Result<Gathered> {
    let ports = opts.ports;
    layout::check_bat_safe(root)?;
    let dir = layout::dir(root);
    if dir.exists() {
        return Err(MigrateError::GateBlocked(match layout::load_json(root)? {
            Some(j) => format!(
                "Mailpit {} is already set up in {}. Nothing was changed.",
                j.version,
                dir.display()
            ),
            None => format!(
                "{} already exists and isn't Mailpit from XAMPP Toolbox (it has no {}). Move or rename it, then \
                 try again. Nothing was changed.",
                dir.display(),
                layout::JSON_NAME
            ),
        }));
    }
    let incoming = layout::incoming_dir(root, &layout::normalize_version(opts.version));
    if incoming.exists() {
        return Err(MigrateError::GateBlocked(format!(
            "{} is left over from an earlier set up. Move or delete it, then try again. Nothing was changed.",
            incoming.display()
        )));
    }

    let mercury = mercury_plan(env, root, work)?;
    check_ports(env, root, ports, mercury.present)?;

    if opts.start_with_windows {
        if let Some(existing) = env.tasks().query(task::TASK_NAME)? {
            if !task::is_ours(&existing, root) {
                return Err(MigrateError::GateBlocked(format!(
                    "a scheduled task named {} already exists and runs {}, not Mailpit from this install. \
                     Remove or rename it in Task Scheduler first. Nothing was changed.",
                    task::TASK_NAME,
                    existing.command
                )));
            }
        }
    }

    // The two .bat files go in the XAMPP folder and are new files.
    let mut bats = Vec::new();
    for (name, path, bytes) in [
        (
            layout::START_BAT,
            layout::start_bat_path(root),
            layout::start_bat(root, ports),
        ),
        (
            layout::STOP_BAT,
            layout::stop_bat_path(root),
            layout::stop_bat(root),
        ),
    ] {
        match std::fs::read(&path) {
            Ok(existing) if existing == bytes => bats.push((name, path, bytes, false)),
            Ok(_) => {
                return Err(MigrateError::GateBlocked(format!(
                    "{} already exists and isn't the file XAMPP Toolbox would write. Move or rename it, then try \
                     again. Nothing was changed.",
                    path.display()
                )))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => bats.push((name, path, bytes, true)),
            Err(e) => return Err(MigrateError::io_at(&path, &e)),
        }
    }

    let release = release::find_pinned(work, opts.version).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "Mailpit {} isn't pinned yet. Run `mailpit release pin {} --approve` first. Nothing was changed.",
            opts.version, opts.version
        ))
    })?;
    // The zip is hashed again and extracted hardened into the work folder.
    let staged = release::extract_pinned(net, work, &release)?;
    let exe_size = std::fs::metadata(&staged.exe)?.len();
    crate::disk::require_free_space(
        root,
        exe_size.saturating_mul(2).saturating_add(SPARE_BYTES),
        "Mailpit",
    )?;
    let test = check::test_start(env, work, &staged.exe, &release.version)?;

    let needs_admin = opts.start_with_windows || (mercury.will_turn_off && mercury.has_services);
    Ok(Gathered {
        release,
        staged,
        mercury,
        test,
        bats,
        needs_admin,
    })
}

// ---- the steps -------------------------------------------------------------------

fn run_setup_steps(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    opts: &SetupOptions,
    g: Gathered,
) -> Result<SetupReport> {
    let ports = opts.ports;
    let mut j = Journal::new(
        Operation::Setup,
        root,
        &g.release.version,
        ports.smtp,
        ports.http,
    );
    j.start_with_windows = opts.start_with_windows;
    j.mercury = MercuryRecord {
        present: g.mercury.present,
        was_running: g.mercury.was_running,
        // Decided and saved before Mercury is touched, so a crash during the
        // turn off is still undone.
        we_turned_off: g.mercury.will_turn_off,
    };
    // Before the first change.
    j.save(work)?;

    let mut outcome_notes = Notes::default();
    let stepped = steps(env, root, work, opts, &g, &mut j, &mut outcome_notes);
    let mut report = SetupReport {
        version: g.release.version.clone(),
        ports,
        outcome: SetupOutcome::Done,
        web_address: format!("http://127.0.0.1:{}", ports.http),
        mercury_turned_off: j.mercury.we_turned_off,
        task_registered: outcome_notes.task_registered,
        php_test: outcome_notes.php_test,
        test_start: Some(g.test.clone()),
        rollback: None,
        warnings: outcome_notes.warnings,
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
                report.outcome = SetupOutcome::NeedsRollback { reason };
                report.mercury_turned_off = j.mercury.we_turned_off;
                report.journal = j;
                return Ok(report);
            }
            crate::jobs::report_progress("Something failed; putting everything back");
            match rollback_with(env, &mut j, work) {
                Ok(r) => {
                    report.outcome = SetupOutcome::RolledBack { reason };
                    report.rollback = Some(r);
                }
                Err(rollback_error) => {
                    report.outcome = SetupOutcome::NeedsRollback {
                        reason: format!(
                            "{reason}. The rollback didn't finish either: {rollback_error}"
                        ),
                    };
                }
            }
            report.mercury_turned_off = false;
            report.task_registered = false;
            report.php_test = None;
            report.journal = j;
            Ok(report)
        }
    }
}

#[derive(Default)]
struct Notes {
    task_registered: bool,
    php_test: Option<bool>,
    warnings: Vec<String>,
}

fn steps(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    opts: &SetupOptions,
    g: &Gathered,
    j: &mut Journal,
    notes: &mut Notes,
) -> Result<()> {
    let ports = opts.ports;
    env.checkpoint("started")?;

    // 2. Mercury off.
    crate::jobs::check_cancelled()?;
    if j.mercury.we_turned_off {
        crate::jobs::report_progress("Turning Mercury off");
        let report = env.mercury_off(root, work)?;
        if !report.changed {
            // It had nothing to turn off after all.
            j.mercury.we_turned_off = false;
            j.save(work)?;
        }
    }
    let waited = if j.mercury.we_turned_off {
        MERCURY_STOP_WAIT
    } else {
        Duration::ZERO
    };
    if !check::poll(env, waited, || {
        matches!(env.probe().holder(ports.smtp), PortHolder::Nobody)
    }) {
        let who = holder_words(&env.probe().holder(ports.smtp)).unwrap_or_default();
        return Err(MigrateError::GateBlocked(format!(
            "port {} is still held by {who} after Mercury was turned off",
            ports.smtp
        )));
    }
    j.set(work, Step::MercuryOff)?;
    env.checkpoint("mercury_off")?;

    // 3. Installed.
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Installing Mailpit");
    install(env, root, work, opts, g, j)?;
    j.set(work, Step::Installed)?;
    env.checkpoint("installed")?;

    // 4. Running.
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Starting Mailpit");
    let json = layout::load_json(root)?
        .ok_or_else(|| MigrateError::Other("mailpit.json wasn't written".into()))?;
    let info = control::launch_detached(env, root, work, &json)?;
    if info.version != g.release.version {
        return Err(MigrateError::GateBlocked(format!(
            "Mailpit says it is version {}, but the pinned release is {}",
            info.version, g.release.version
        )));
    }
    j.set(work, Step::Running)?;
    env.checkpoint("running")?;

    // 5. Verified.
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Sending a test message");
    let before = info.messages;
    env.send_test_mail(ports.smtp, TEST_SUBJECT).map_err(|e| {
        MigrateError::GateBlocked(format!("Mailpit wouldn't take a test message ({e})"))
    })?;
    let mut expected = before + 1;
    let after = env.info(ports.http).map_or(0, |i| i.messages);
    if after != expected {
        return Err(MigrateError::GateBlocked(format!(
            "the test message didn't arrive: Mailpit holds {after} messages, expected {expected}"
        )));
    }
    if opts.php_test {
        crate::jobs::report_progress("Sending a test message through PHP");
        env.php_mail_test(root, ports.smtp, PHP_TEST_SUBJECT)?;
        expected += 1;
        let after = env.info(ports.http).map_or(0, |i| i.messages);
        if after != expected {
            return Err(MigrateError::GateBlocked(format!(
                "PHP's mail() didn't deliver to Mailpit: it holds {after} messages, expected {expected}"
            )));
        }
        notes.php_test = Some(true);
    }
    j.set(work, Step::Verified)?;
    env.checkpoint("verified")?;

    // 6. The task.
    if opts.start_with_windows {
        crate::jobs::check_cancelled()?;
        crate::jobs::report_progress("Registering the Start with Windows task");
        // Registering may succeed and a crash follow: a rollback removes a
        // task of ours whether or not this step finished.
        task::register_for(env.tasks(), &j.task_name, root, ports)?;
        let registered = env.tasks().query(&j.task_name)?;
        match registered {
            Some(info) if task::is_ours(&info, root) && info.enabled => {}
            _ => {
                return Err(MigrateError::GateBlocked(
                    "the Start with Windows task was registered but can't be read back as enabled"
                        .into(),
                ))
            }
        }
        let mut json = layout::load_json(root)?
            .ok_or_else(|| MigrateError::Other("mailpit.json is missing".into()))?;
        json.task_name = Some(j.task_name.clone());
        layout::save_json(root, &json)?;
        notes.task_registered = true;
        j.set(work, Step::TaskRegistered)?;
        env.checkpoint("task_registered")?;
    }

    // 7. Done.
    j.set(work, Step::Done)?;
    Ok(())
}

/// Copies the staged files to `mailpit-incoming-<ver>`, makes `data` and
/// `logs`, writes `mailpit.json`, renames the folder into place and writes
/// the `.bat` files.
fn install(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    opts: &SetupOptions,
    g: &Gathered,
    j: &mut Journal,
) -> Result<()> {
    let ports = opts.ports;
    let version = &g.release.version;
    let incoming = layout::incoming_dir(root, version);
    let dir = layout::dir(root);
    crate::component_swap::create_dir_all_with_retry(&incoming, FILE_TIMEOUT)?;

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
    let exe_sha256 = crate::hash::sha256_file(&incoming.join(layout::EXE_NAME))?;
    for sub in ["data", "logs"] {
        let path = incoming.join(sub);
        crate::component_swap::create_dir_all_with_retry(&path, FILE_TIMEOUT)?;
        if opts.start_with_windows {
            // The task runs Mailpit as Local Service, which must be able to
            // write its database and log.
            env.grant_local_service(&path)?;
        }
    }
    files.push(layout::JSON_NAME.to_owned());
    let root_files: Vec<String> = g
        .bats
        .iter()
        .filter(|(_, _, _, write)| *write)
        .map(|(name, ..)| (*name).to_owned())
        .collect();
    let json = MailpitJson {
        schema: layout::SCHEMA,
        version: version.clone(),
        sha256: g.release.sha256.clone(),
        exe_sha256,
        args: layout::install_args(root, ports),
        smtp_port: ports.smtp,
        http_port: ports.http,
        task_name: None,
        mercury_turned_off_by_setup: j.mercury.we_turned_off,
        mercury_was_running: j.mercury.was_running,
        files,
        root_files: root_files.clone(),
        installed_at: chrono::Local::now().to_rfc3339(),
    };
    crate::safety_io::atomic_write(
        &incoming.join(layout::JSON_NAME),
        &serde_json::to_vec_pretty(&json)?,
    )?;
    // All-or-nothing: the same drive.
    crate::component_swap::rename_with_retry(&incoming, &dir, RENAME_TIMEOUT)?;

    // The `.bat` files, recorded before they are written.
    j.bat_written = root_files;
    j.save(work)?;
    for (_, path, bytes, write) in &g.bats {
        if *write {
            crate::safety_io::atomic_write(path, bytes)?;
        }
    }
    Ok(())
}

// ---- rollback ----------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
pub struct RollbackReport {
    /// What was put back, one plain sentence each.
    pub restored: Vec<String>,
    /// Where the `mailpit` folder (and a leftover incoming copy) went.
    pub failed_dirs: Vec<PathBuf>,
    /// What couldn't be undone; the journal stays open.
    pub problems: Vec<String>,
}

/// Undoes a set up that didn't finish, judging by what is on disk and not by
/// the journal alone, in reverse order. Nothing is deleted. Runs without the
/// chance to cancel. Closes the journal when everything is undone;
/// otherwise leaves it open and says what is left.
pub fn rollback_with(env: &dyn Env, j: &mut Journal, work: &Path) -> Result<RollbackReport> {
    crate::jobs::uncancellable(|| rollback_steps(env, j, work))
}

fn rollback_steps(env: &dyn Env, j: &mut Journal, work: &Path) -> Result<RollbackReport> {
    let root = j.xampp_root.clone();
    let dir = layout::dir(&root);
    let mut report = RollbackReport::default();
    // The folder is ours when it has our `mailpit.json`; one that was there
    // before set up (refused at the start) is never touched.
    let ours = layout::json_path(&root).is_file();

    // 1. Stop Mailpit.
    if ours {
        match control::stop_mailpit(env, &root, Some(&j.task_name)) {
            Ok(true) => report.restored.push("Mailpit was stopped.".into()),
            Ok(false) => {}
            Err(e) => report
                .problems
                .push(format!("Mailpit couldn't be stopped: {e}")),
        }
    }

    // 2. The task, when it is ours.
    if j.start_with_windows {
        match task::delete_owned(env.tasks(), &j.task_name, &root) {
            Ok(task::DeleteOutcome::Removed) => report
                .restored
                .push("The Start with Windows task was removed.".into()),
            Ok(task::DeleteOutcome::Absent) => {}
            Ok(task::DeleteOutcome::Foreign(m)) => report.restored.push(m),
            Err(e) => report.problems.push(format!(
                "The Start with Windows task couldn't be removed: {e}"
            )),
        }
    }

    // 3. The folders, moved aside. A problem so far leaves them where they
    // are: moving a folder from under a running program would fail anyway.
    if report.problems.is_empty() {
        let incoming = layout::incoming_dir(&root, &j.version);
        let moved = |from: &Path, suffix: &str, report: &mut RollbackReport, what: &str| {
            let to = super::unused_name(&root, layout::FAILED_PREFIX, suffix);
            match crate::component_swap::rename_with_retry(from, &to, RENAME_TIMEOUT) {
                Ok(()) => {
                    report.restored.push(format!(
                        "{what} was moved to {} (nothing was deleted).",
                        to.display()
                    ));
                    report.failed_dirs.push(to);
                }
                Err(e) => report
                    .problems
                    .push(format!("{} couldn't be moved aside: {e}", from.display())),
            }
        };
        if ours && dir.exists() {
            moved(&dir, "", &mut report, "The mailpit folder");
        }
        if incoming.exists() {
            moved(&incoming, "-incoming", &mut report, "The unfinished copy");
        }
        j.failed_dir = report.failed_dirs.first().cloned();
    }

    // 4. The `.bat` files, only when they are exactly what this app wrote.
    let ports = Ports {
        smtp: j.smtp_port,
        http: j.http_port,
    };
    for name in &j.bat_written {
        let path = root.join(name);
        let expected = match name.as_str() {
            layout::START_BAT => layout::start_bat(&root, ports),
            layout::STOP_BAT => layout::stop_bat(&root),
            _ => continue,
        };
        match std::fs::read(&path) {
            Ok(bytes) if bytes == expected => {
                match crate::component_swap::remove_file_with_retry(&path, FILE_TIMEOUT) {
                    Ok(()) => report.restored.push(format!("{name} was removed.")),
                    Err(e) => report
                        .problems
                        .push(format!("{name} couldn't be removed: {e}")),
                }
            }
            Ok(_) => report
                .restored
                .push(format!("{name} was changed since, so it was left alone.")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => report
                .problems
                .push(format!("{name} couldn't be read: {e}")),
        }
    }

    // 5. Mercury, through its own journal. Not while Mailpit may still hold
    // port 25.
    if report.problems.is_empty() {
        match restore_mercury(env, j, &root, work) {
            Ok(Some(text)) => report.restored.push(text),
            Ok(None) => {}
            Err(e) => report
                .problems
                .push(format!("Mercury couldn't be turned back on: {e}")),
        }
    }

    // 6. The record of the start.
    let _ = std::fs::remove_file(crate::module_process::record_path(work, layout::MODULE_ID));

    if report.problems.is_empty() {
        j.set(work, Step::RolledBack)?;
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

/// Turns Mercury back on when this set up turned it off.
pub(crate) fn restore_mercury(
    env: &dyn Env,
    j: &Journal,
    root: &Path,
    work: &Path,
) -> Result<Option<String>> {
    if !j.mercury.we_turned_off {
        return Ok(None);
    }
    let Some(power) = crate::component_power::load_journal(work, "mercury")? else {
        return Ok(None);
    };
    match power.state {
        PowerState::On => Ok(None),
        PowerState::TurningOff => {
            // Finish the interrupted turn off, then undo it.
            env.mercury_off(root, work)?;
            env.mercury_on(root, work).map(|r| Some(r.message))
        }
        PowerState::Off | PowerState::TurningOn => {
            env.mercury_on(root, work).map(|r| Some(r.message))
        }
    }
}

// ---- recovery ------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct RecoverReport {
    /// `rolled_back`, or `finished` for a switch back or remove that was
    /// completed.
    pub action: &'static str,
    pub message: String,
    pub rollback: Option<RollbackReport>,
}

/// `mailpit recover`: finishes an interrupted change. A set up that didn't
/// finish is rolled back (judging by the journal and what is on disk); an
/// interrupted switch back or remove is carried through to its end.
pub fn recover_on(
    env: &dyn Env,
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
) -> Result<RecoverReport> {
    let mut j = journal::open_journal(work_root)?
        .ok_or_else(|| MigrateError::GateBlocked("there's no Mailpit change to recover".into()))?;
    let root = std::path::absolute(xampp_root.unwrap_or(&j.xampp_root))?;
    if crate::safety_io::normalized(&root)? != crate::safety_io::normalized(&j.xampp_root)? {
        return Err(MigrateError::GateBlocked(format!(
            "the Mailpit change in progress is for {}, not {}",
            j.xampp_root.display(),
            root.display()
        )));
    }
    let common = Common {
        xampp_root: Some(&root),
        work_root,
        typed_root,
        allow_production_writes,
    };
    let _g = gate_for(root.clone(), &common, "Recovering Mailpit")?;
    if j.mercury.we_turned_off || j.start_with_windows {
        env.require_elevated("Recovering Mailpit")?;
    }
    match j.operation {
        Operation::Setup => {
            let report = rollback_with(env, &mut j, work_root)?;
            Ok(RecoverReport {
                action: "rolled_back",
                message: format!(
                    "The set up of Mailpit {} didn't finish; everything is back as it was.",
                    j.version
                ),
                rollback: Some(report),
            })
        }
        Operation::Update => {
            let report = super::update::rollback_with(env, &mut j, work_root)?;
            Ok(RecoverReport {
                action: "rolled_back",
                message: format!(
                    "The update to Mailpit {} didn't finish; the old Mailpit is back.",
                    j.version
                ),
                rollback: Some(report),
            })
        }
        Operation::SwitchBack => {
            let message = super::back::finish_switch_back(env, &root, work_root, &mut j)?;
            Ok(RecoverReport {
                action: "finished",
                message,
                rollback: None,
            })
        }
        Operation::Remove => {
            let message = super::back::finish_remove(env, &root, work_root, &mut j)?;
            Ok(RecoverReport {
                action: "finished",
                message,
                rollback: None,
            })
        }
    }
}

pub fn recover(
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
) -> Result<RecoverReport> {
    recover_on(
        &LiveEnv::new(work_root),
        xampp_root,
        work_root,
        typed_root,
        allow_production_writes,
    )
}
