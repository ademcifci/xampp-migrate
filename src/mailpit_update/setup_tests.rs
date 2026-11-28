//! Tests for set up, rollback, recovery, switch back, remove, start and stop,
//! and the task switch, against a fake machine (no network, no real program,
//! no real task, no real service).
use std::path::{Path, PathBuf};

use super::env::fake::FakeEnv;
use super::journal::{self, Operation, Step};
use super::layout::{self, Ports};
use super::release::tests::{good_zip, net_for, FakeNet};
use super::setup::{self, SetupOptions, SetupOutcome, SetupReport};
use super::{back, check, control, release, task, Common};
use crate::component_service::StartType;

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    work: PathBuf,
    typed: String,
    env: FakeEnv,
    net: FakeNet,
    php_ini: Vec<u8>,
}

impl Fixture {
    fn new(mercury: bool, mercury_running: bool) -> Self {
        let base = std::env::temp_dir().join(format!("xt-mpsetup-{:016x}", rand::random::<u64>()));
        let root = base.join("xampp");
        let work = base.join("work");
        for d in ["apache", "htdocs", "mysql", "php"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        if mercury {
            std::fs::create_dir_all(root.join("MercuryMail")).unwrap();
        }
        std::fs::create_dir_all(&work).unwrap();
        let php_ini =
            b"[mail function]\r\nSMTP = localhost\r\nsmtp_port = 25\r\n;sendmail_path =\r\n"
                .to_vec();
        std::fs::write(root.join("php").join("php.ini"), &php_ini).unwrap();
        let zip = good_zip();
        let net = net_for("1.34.0", &zip, &zip);
        release::pin_with(&net, &work, "1.34.0", true).unwrap();
        let env = FakeEnv::new(&root, mercury, mercury_running);
        Self {
            typed: root.display().to_string(),
            base,
            root,
            work,
            env,
            net,
            php_ini,
        }
    }

    fn opts(&self) -> SetupOptions<'_> {
        SetupOptions {
            xampp_root: Some(&self.root),
            work_root: &self.work,
            version: "1.34.0",
            start_with_windows: false,
            php_test: false,
            auto_rollback: true,
            ports: Ports::default(),
            typed_root: &self.typed,
            allow_production_writes: true,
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

    fn setup(&self, opts: &SetupOptions) -> crate::Result<SetupReport> {
        setup::setup_with(&self.env, &self.net, opts)
    }

    fn recover(&self) -> crate::Result<setup::RecoverReport> {
        setup::recover_on(&self.env, Some(&self.root), &self.work, &self.typed, true)
    }

    fn names(&self) -> Vec<String> {
        names(&self.root)
    }

    fn mercury_state(&self) -> (StartType, bool) {
        let s = self.env.mercury.state("Mercury");
        (s.start_type, s.running)
    }

    fn mailpit_exe(&self) -> PathBuf {
        layout::exe(&self.root)
    }

    fn running(&self) -> usize {
        self.env.procs.count(&self.mailpit_exe())
    }

    fn fail_at(&self, name: &str) {
        *self.env.fail_at.borrow_mut() = Some(name.to_owned());
    }

    fn no_failures(&self) {
        *self.env.fail_at.borrow_mut() = None;
        self.env.fail.borrow_mut().clear();
    }

    fn journal_step(&self) -> Option<Step> {
        journal::load_journal(&self.work).unwrap().map(|j| j.step)
    }

    fn php_ini_unchanged(&self) {
        assert_eq!(
            std::fs::read(self.root.join("php").join("php.ini")).unwrap(),
            self.php_ini,
            "php.ini changed"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

fn is_failed_dir(name: &str) -> bool {
    name.starts_with(layout::FAILED_PREFIX)
}

/// Asserts that Mercury, the folder and the task list are as they were.
fn assert_back_as_before(f: &Fixture, before: &[String], mercury: (StartType, bool)) {
    let now: Vec<String> = f
        .names()
        .into_iter()
        .filter(|n| !is_failed_dir(n))
        .collect();
    assert_eq!(now, before, "the XAMPP folder isn't as it was");
    assert_eq!(f.mercury_state(), mercury, "Mercury isn't as it was");
    assert_eq!(f.running(), 0, "Mailpit is still running");
    assert!(f.env.tasks.tasks.borrow().is_empty(), "a task is left");
    f.php_ini_unchanged();
}

// ---- set up: the good path ------------------------------------------------------

#[test]
fn set_up_turns_mercury_off_installs_starts_and_catches_a_test_message() {
    let f = Fixture::new(true, true);
    let report = f.setup(&f.opts()).unwrap();
    assert!(
        matches!(report.outcome, SetupOutcome::Done),
        "{:?}",
        report.outcome
    );
    assert_eq!(report.version, "1.34.0");
    assert_eq!(report.web_address, "http://127.0.0.1:8025");
    assert!(report.mercury_turned_off);
    assert_eq!(f.mercury_state(), (StartType::Disabled, false));
    assert_eq!(f.running(), 1);
    assert_eq!(f.env.messages.get(), 1);
    for path in [
        layout::exe(&f.root),
        layout::json_path(&f.root),
        layout::data_dir(&f.root),
        layout::logs_dir(&f.root),
        layout::dir(&f.root).join("LICENSE"),
        layout::start_bat_path(&f.root),
        layout::stop_bat_path(&f.root),
    ] {
        assert!(path.exists(), "{} is missing", path.display());
    }
    let json = layout::load_json(&f.root).unwrap().unwrap();
    assert_eq!(json.version, "1.34.0");
    assert!(json.mercury_turned_off_by_setup && json.mercury_was_running);
    assert_eq!(json.task_name, None);
    assert_eq!(json.root_files, vec![layout::START_BAT, layout::STOP_BAT]);
    assert_eq!(json.args, layout::install_args(&f.root, Ports::default()));
    // The process was started with those exact arguments.
    let started = f.env.procs.calls.borrow().join("\n");
    assert!(
        started.contains("--smtp 127.0.0.1:25 --listen 127.0.0.1:8025"),
        "{started}"
    );
    assert!(started.contains("--disable-version-check --max 500"));
    assert_eq!(f.journal_step(), Some(Step::Done));
    assert!(!f
        .names()
        .iter()
        .any(|n| n.starts_with(layout::INCOMING_PREFIX)));
    assert!(crate::module_process::load_record(&f.work, "mailpit").is_some());
    f.php_ini_unchanged();
    // No administrator rights were needed for the files; Mercury's service
    // was the reason to ask.
    assert!(f
        .env
        .elevation_asked
        .borrow()
        .iter()
        .any(|a| a.contains("Setting up Mailpit")));
    // No task without the option.
    assert!(f.env.tasks.tasks.borrow().is_empty());
}

#[test]
fn set_up_without_mercury_installed_works_and_asks_for_no_administrator_rights() {
    let f = Fixture::new(false, false);
    f.env.elevated.set(false);
    let report = f.setup(&f.opts()).unwrap();
    assert!(matches!(report.outcome, SetupOutcome::Done));
    assert!(!report.mercury_turned_off);
    assert!(f.env.elevation_asked.borrow().is_empty());
    assert_eq!(f.running(), 1);
}

#[test]
fn a_mercury_that_is_stopped_is_still_turned_off_so_it_cant_start_over_mailpit() {
    let f = Fixture::new(true, false);
    let report = f.setup(&f.opts()).unwrap();
    assert!(matches!(report.outcome, SetupOutcome::Done));
    assert_eq!(f.mercury_state(), (StartType::Disabled, false));
    let json = layout::load_json(&f.root).unwrap().unwrap();
    assert!(json.mercury_turned_off_by_setup);
    assert!(!json.mercury_was_running);
}

#[test]
fn start_with_windows_registers_the_task_and_lets_local_service_use_the_folders() {
    let f = Fixture::new(true, true);
    let mut opts = f.opts();
    opts.start_with_windows = true;
    let report = f.setup(&opts).unwrap();
    assert!(
        matches!(report.outcome, SetupOutcome::Done),
        "{:?}",
        report.outcome
    );
    assert!(report.task_registered);
    let tasks = f.env.tasks.tasks.borrow();
    let ours = tasks.get(task::TASK_NAME).expect("the task is registered");
    assert!(task::is_ours(ours, &f.root));
    assert!(ours.arguments.contains("--disable-version-check"));
    let xml = f.env.tasks.last_xml.borrow().clone().unwrap();
    assert!(xml.contains("S-1-5-19") && xml.contains("BootTrigger"));
    let calls = f.env.calls.borrow().join("\n");
    assert!(calls.contains("grant") && calls.contains("data"), "{calls}");
    assert!(calls.contains("logs"));
    let json = layout::load_json(&f.root).unwrap().unwrap();
    assert_eq!(json.task_name.as_deref(), Some(task::TASK_NAME));
}

#[test]
fn the_php_test_sends_a_message_through_php_too() {
    let f = Fixture::new(false, false);
    let mut opts = f.opts();
    opts.php_test = true;
    let report = f.setup(&opts).unwrap();
    assert_eq!(report.php_test, Some(true));
    assert_eq!(f.env.php_mails.get(), 1);
    assert_eq!(f.env.messages.get(), 2);
}

#[test]
fn a_failed_php_test_rolls_back() {
    let f = Fixture::new(true, true);
    let before: Vec<String> = f.names();
    f.env.fail_op("php_mail");
    let mut opts = f.opts();
    opts.php_test = true;
    let report = f.setup(&opts).unwrap();
    assert!(matches!(report.outcome, SetupOutcome::RolledBack { .. }));
    assert_back_as_before(&f, &before, (StartType::Automatic, true));
}

#[test]
fn other_ports_are_used_everywhere_and_stay_on_loopback() {
    let f = Fixture::new(false, false);
    let mut opts = f.opts();
    opts.ports = Ports {
        smtp: 1025,
        http: 18025,
    };
    let report = f.setup(&opts).unwrap();
    assert!(
        matches!(report.outcome, SetupOutcome::Done),
        "{:?}",
        report.outcome
    );
    assert_eq!(report.web_address, "http://127.0.0.1:18025");
    let json = layout::load_json(&f.root).unwrap().unwrap();
    assert_eq!((json.smtp_port, json.http_port), (1025, 18025));
    assert!(json.args.contains(&"127.0.0.1:1025".to_owned()));
    let bat = String::from_utf8(std::fs::read(layout::start_bat_path(&f.root)).unwrap()).unwrap();
    assert!(bat.contains("127.0.0.1:1025") && bat.contains("127.0.0.1:18025"));
}

// ---- set up: refusals, each before any change ----------------------------------------

/// A refusal leaves the folder, Mercury, tasks and the journal as they were.
fn assert_refused(f: &Fixture, opts: &SetupOptions, needle: &str) {
    let before = f.names();
    let mercury = if f.env.mercury.services.borrow().is_empty() {
        (StartType::Automatic, false)
    } else {
        f.mercury_state()
    };
    let err = match f.setup(opts) {
        Err(e) => e.to_string(),
        Ok(_) => panic!("wanted a refusal containing {needle:?}"),
    };
    assert!(err.contains(needle), "wanted {needle:?} in {err}");
    assert_eq!(f.names(), before, "the folder changed");
    if !f.env.mercury.services.borrow().is_empty() {
        assert_eq!(f.mercury_state(), mercury, "Mercury changed");
    }
    assert_eq!(f.journal_step(), None, "a journal was written");
    assert_eq!(f.running(), 0);
    assert!(f.env.tasks.tasks.borrow().is_empty());
}

#[test]
fn a_mercury_running_from_the_control_panel_is_refused() {
    let f = Fixture::new(true, false);
    f.env.control_panel.set(true);
    assert_refused(&f, &f.opts(), "running from the XAMPP Control Panel");
}

#[test]
fn port_25_held_by_another_program_is_refused_naming_it() {
    let f = Fixture::new(true, false);
    f.env
        .others
        .borrow_mut()
        .insert(25, (321, PathBuf::from(r"C:\Program Files\Foo\smtpd.exe")));
    assert_refused(&f, &f.opts(), "PID 321 (smtpd.exe)");
}

#[test]
fn port_25_held_by_another_program_is_refused_without_mercury_too() {
    let f = Fixture::new(false, false);
    f.env
        .others
        .borrow_mut()
        .insert(25, (322, PathBuf::from(r"C:\x\other.exe")));
    assert_refused(&f, &f.opts(), "PID 322 (other.exe)");
}

#[test]
fn port_8025_held_by_another_program_is_refused() {
    let f = Fixture::new(false, false);
    f.env
        .others
        .borrow_mut()
        .insert(8025, (400, PathBuf::from(r"C:\x\web.exe")));
    assert_refused(&f, &f.opts(), "port 8025 is held by PID 400 (web.exe)");
}

#[test]
fn an_existing_mailpit_folder_without_mailpit_json_is_refused() {
    let f = Fixture::new(false, false);
    std::fs::create_dir_all(layout::dir(&f.root)).unwrap();
    std::fs::write(layout::dir(&f.root).join("their.txt"), b"mine").unwrap();
    assert_refused(&f, &f.opts(), "isn't Mailpit from XAMPP Toolbox");
    assert!(layout::dir(&f.root).join("their.txt").is_file());
}

#[test]
fn a_mailpit_that_is_already_set_up_is_refused() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    f.env.procs.running.borrow_mut().clear();
    let err = f.setup(&f.opts()).err().unwrap().to_string();
    assert!(err.contains("already set up"), "{err}");
}

#[test]
fn a_bat_file_that_differs_is_refused() {
    let f = Fixture::new(false, false);
    std::fs::write(layout::start_bat_path(&f.root), b"@echo my own script\r\n").unwrap();
    assert_refused(&f, &f.opts(), "isn't the file XAMPP Toolbox would write");
    assert_eq!(
        std::fs::read(layout::start_bat_path(&f.root)).unwrap(),
        b"@echo my own script\r\n"
    );
}

#[test]
fn a_bat_file_that_is_identical_is_accepted_and_never_removed_by_a_rollback() {
    let f = Fixture::new(false, false);
    let bytes = layout::start_bat(&f.root, Ports::default());
    std::fs::write(layout::start_bat_path(&f.root), &bytes).unwrap();
    f.fail_at("verified");
    let report = f.setup(&f.opts()).unwrap();
    assert!(matches!(report.outcome, SetupOutcome::RolledBack { .. }));
    assert_eq!(
        std::fs::read(layout::start_bat_path(&f.root)).unwrap(),
        bytes
    );
    assert!(!layout::stop_bat_path(&f.root).exists());
}

#[test]
fn without_production_write_authorization_nothing_happens() {
    let f = Fixture::new(true, true);
    let mut opts = f.opts();
    opts.allow_production_writes = false;
    assert_refused(&f, &opts, "needs production-write authorization");
}

#[test]
fn a_wrong_typed_folder_is_refused() {
    let f = Fixture::new(true, true);
    let mut opts = f.opts();
    opts.typed_root = r"D:\somewhere\else";
    assert_refused(&f, &opts, "typed folder doesn't match");
}

#[test]
fn a_release_that_isnt_pinned_is_refused() {
    let f = Fixture::new(false, false);
    let mut opts = f.opts();
    opts.version = "1.35.0";
    assert_refused(&f, &opts, "isn't pinned yet");
}

#[test]
fn without_administrator_rights_a_mercury_service_refuses_before_any_change() {
    let f = Fixture::new(true, true);
    f.env.elevated.set(false);
    assert_refused(&f, &f.opts(), "needs administrator rights");
    assert_eq!(f.mercury_state(), (StartType::Automatic, true));
}

#[test]
fn start_with_windows_without_administrator_rights_refuses_before_any_change() {
    let f = Fixture::new(false, false);
    f.env.elevated.set(false);
    let mut opts = f.opts();
    opts.start_with_windows = true;
    assert_refused(&f, &opts, "needs administrator rights");
}

#[test]
fn a_task_of_that_name_that_runs_something_else_is_refused() {
    let f = Fixture::new(false, false);
    f.env
        .tasks
        .put(task::TASK_NAME, r"C:\Windows\System32\calc.exe", "");
    let mut opts = f.opts();
    opts.start_with_windows = true;
    let err = f.setup(&opts).err().unwrap().to_string();
    assert!(err.contains("calc.exe"), "{err}");
    assert!(f.env.tasks.tasks.borrow().contains_key(task::TASK_NAME));
    assert!(!layout::dir(&f.root).exists());
}

#[test]
fn an_open_mailpit_change_blocks_another_set_up() {
    let f = Fixture::new(false, false);
    f.fail_at("installed");
    let mut opts = f.opts();
    opts.auto_rollback = false;
    let report = f.setup(&opts).unwrap();
    assert!(matches!(report.outcome, SetupOutcome::NeedsRollback { .. }));
    f.no_failures();
    let err = f.setup(&f.opts()).err().unwrap().to_string();
    assert!(
        err.contains("was interrupted") && err.contains("mailpit recover"),
        "{err}"
    );
}

#[test]
fn another_components_open_journal_blocks_set_up() {
    let f = Fixture::new(false, false);
    std::fs::write(
        f.work.join("tomcat-update-journal.json"),
        br#"{"step":"copied"}"#,
    )
    .unwrap();
    let err = f.setup(&f.opts()).err().unwrap().to_string();
    assert!(err.contains("still open"), "{err}");
    assert!(!layout::dir(&f.root).exists());
}

#[test]
fn an_open_mailpit_journal_blocks_other_components_and_is_listed_at_launch() {
    let f = Fixture::new(false, false);
    f.fail_at("installed");
    let mut opts = f.opts();
    opts.auto_rollback = false;
    f.setup(&opts).unwrap();
    let err = crate::component_swap::ensure_no_other_update(
        &f.work,
        crate::component_swap::Component::Tomcat,
    )
    .err()
    .unwrap()
    .to_string();
    assert!(err.contains(journal::JOURNAL_FILE), "{err}");
    let open = crate::component_swap::open_records(&f.work);
    assert!(
        open.iter()
            .any(|r| r.what == "Mailpit change" && r.detail == "installed"),
        "{open:?}"
    );
    f.no_failures();
    f.recover().unwrap();
    assert!(crate::component_swap::open_records(&f.work).is_empty());
}

// ---- set up: a failure at each step rolls back cleanly ---------------------------------

const STEPS: [&str; 6] = [
    "started",
    "mercury_off",
    "installed",
    "running",
    "verified",
    "task_registered",
];

#[test]
fn a_failure_at_each_step_rolls_back_to_mercury_on_and_nothing_left_over() {
    for step in STEPS {
        let f = Fixture::new(true, true);
        f.php_ini_unchanged();
        let before = f.names();
        f.fail_at(step);
        let mut opts = f.opts();
        opts.start_with_windows = true;
        let report = f.setup(&opts).unwrap();
        let SetupOutcome::RolledBack { reason } = &report.outcome else {
            panic!("{step}: {:?}", report.outcome);
        };
        assert!(reason.contains(step), "{step}: {reason}");
        assert_back_as_before(&f, &before, (StartType::Automatic, true));
        assert_eq!(f.journal_step(), Some(Step::RolledBack), "{step}");
        // From `installed` on there is a folder to keep; it's moved aside,
        // never deleted.
        let failed: Vec<String> = f.names().into_iter().filter(|n| is_failed_dir(n)).collect();
        let installed = !matches!(step, "started" | "mercury_off");
        assert_eq!(failed.len(), usize::from(installed), "{step}: {failed:?}");
        if installed {
            assert!(
                f.root.join(&failed[0]).join("mailpit.exe").is_file(),
                "{step}"
            );
        }
        assert!(!layout::start_bat_path(&f.root).exists(), "{step}");
        assert!(!layout::stop_bat_path(&f.root).exists(), "{step}");
        assert!(!layout::dir(&f.root).exists(), "{step}");
        assert!(crate::module_process::load_record(&f.work, "mailpit").is_none());
        // Mercury answers on port 25 again.
        assert!(matches!(
            crate::filezilla_update::verify::BannerProbe::banner(&f.env, 25),
            Some(b) if b.contains("ESMTP")
        ));
    }
}

#[test]
fn a_failing_operation_at_each_step_rolls_back_too() {
    for op in ["mercury_off", "grant", "send_test_mail"] {
        let f = Fixture::new(true, true);
        let before = f.names();
        f.env.fail_op(op);
        let mut opts = f.opts();
        opts.start_with_windows = true;
        let report = f.setup(&opts).unwrap();
        assert!(
            matches!(report.outcome, SetupOutcome::RolledBack { .. }),
            "{op}: {:?}",
            report.outcome
        );
        assert_back_as_before(&f, &before, (StartType::Automatic, true));
    }
}

#[test]
fn a_task_that_wont_register_rolls_back() {
    let f = Fixture::new(true, true);
    let before = f.names();
    f.env.tasks.fail_register.set(true);
    let mut opts = f.opts();
    opts.start_with_windows = true;
    let report = f.setup(&opts).unwrap();
    let SetupOutcome::RolledBack { reason } = &report.outcome else {
        panic!("{:?}", report.outcome)
    };
    assert!(reason.contains("access is denied"), "{reason}");
    assert_back_as_before(&f, &before, (StartType::Automatic, true));
}

#[test]
fn a_mailpit_that_cant_start_rolls_back() {
    let f = Fixture::new(true, true);
    let before = f.names();
    f.env.procs.fail_start.set(true);
    let report = f.setup(&f.opts()).unwrap();
    assert!(matches!(report.outcome, SetupOutcome::RolledBack { .. }));
    assert_back_as_before(&f, &before, (StartType::Automatic, true));
}

#[test]
fn a_test_copy_that_never_answers_is_refused_before_anything_changes() {
    let f = Fixture::new(true, true);
    let before = f.names();
    f.env.never_answers.set(true);
    assert_refused(&f, &f.opts(), "didn't answer");
    assert_eq!(f.names(), before);
}

#[test]
fn a_wrong_version_is_refused_before_anything_changes() {
    let f = Fixture::new(true, true);
    *f.env.version.borrow_mut() = "1.33.0".into();
    assert_refused(&f, &f.opts(), "pinned release is 1.34.0");
}

#[test]
fn a_mailpit_that_stops_answering_after_the_install_rolls_back() {
    let f = Fixture::new(true, true);
    let before = f.names();
    *f.env.silence_after.borrow_mut() = Some("installed".into());
    let report = f.setup(&f.opts()).unwrap();
    let SetupOutcome::RolledBack { reason } = &report.outcome else {
        panic!("{:?}", report.outcome)
    };
    assert!(reason.contains("didn't answer"), "{reason}");
    f.env.never_answers.set(false);
    assert_back_as_before(&f, &before, (StartType::Automatic, true));
}

#[test]
fn a_mailpit_that_reports_another_version_after_the_install_rolls_back() {
    let f = Fixture::new(true, true);
    let before = f.names();
    *f.env.version_after.borrow_mut() = Some(("installed".into(), "1.33.0".into()));
    let report = f.setup(&f.opts()).unwrap();
    let SetupOutcome::RolledBack { reason } = &report.outcome else {
        panic!("{:?}", report.outcome)
    };
    assert!(reason.contains("pinned release is 1.34.0"), "{reason}");
    assert_back_as_before(&f, &before, (StartType::Automatic, true));
}

#[test]
fn a_user_who_had_mercury_off_keeps_it_off_through_a_rollback() {
    let f = Fixture::new(true, true);
    // The person turned Mercury off earlier, with B1's Turn off.
    crate::mailpit_update::env::Env::mercury_off(&f.env, &f.root, &f.work).unwrap();
    assert_eq!(f.mercury_state(), (StartType::Disabled, false));
    f.fail_at("installed");
    let report = f.setup(&f.opts()).unwrap();
    assert!(matches!(report.outcome, SetupOutcome::RolledBack { .. }));
    assert_eq!(f.mercury_state(), (StartType::Disabled, false));
    assert!(!report.journal.mercury.we_turned_off);
}

// ---- crash recovery ----------------------------------------------------------------------

#[test]
fn setup_rollback_retries_failed_owned_task_deletion_before_restoring_mercury() {
    let f = Fixture::new(true, true);
    f.fail_at("task_registered");
    let mut opts = f.opts();
    opts.start_with_windows = true;
    opts.auto_rollback = false;
    f.setup(&opts).unwrap();
    f.no_failures();
    f.env.tasks.fail_delete.set(true);
    assert!(f.recover().is_err());
    assert!(journal::open_journal(&f.work).unwrap().is_some());
    assert!(layout::json_path(&f.root).is_file());
    assert_eq!(f.mercury_state(), (StartType::Disabled, false));
    f.env.tasks.fail_delete.set(false);
    f.recover().unwrap();
    assert!(f.env.tasks.tasks.borrow().is_empty());
    assert_eq!(f.mercury_state(), (StartType::Automatic, true));
}

#[test]
fn a_crash_at_each_step_is_rolled_back_by_recover() {
    for step in STEPS {
        let f = Fixture::new(true, true);
        let before = f.names();
        f.fail_at(step);
        let mut opts = f.opts();
        opts.start_with_windows = true;
        opts.auto_rollback = false;
        let report = f.setup(&opts).unwrap();
        assert!(
            matches!(report.outcome, SetupOutcome::NeedsRollback { .. }),
            "{step}: {:?}",
            report.outcome
        );
        assert!(
            journal::open_journal(&f.work).unwrap().is_some(),
            "{step}: the journal is closed"
        );
        f.no_failures();
        let recovered = f.recover().unwrap();
        assert_eq!(recovered.action, "rolled_back", "{step}");
        assert_back_as_before(&f, &before, (StartType::Automatic, true));
        assert_eq!(f.journal_step(), Some(Step::RolledBack), "{step}");
    }
}

#[test]
fn recover_after_a_crash_in_the_middle_of_mercurys_turn_off_finishes_then_undoes_it() {
    let f = Fixture::new(true, true);
    // Make Mercury's own journal say it was interrupted while turning off.
    let mut j = journal::Journal::new(Operation::Setup, &f.root, "1.34.0", 25, 8025);
    j.mercury = journal::MercuryRecord {
        present: true,
        was_running: true,
        we_turned_off: true,
    };
    j.save(&f.work).unwrap();
    crate::component_power::turn_off_with(
        &f.root,
        &f.work,
        "mercury",
        &crate::component_power::Context {
            services: &f.env.mercury,
            registered: vec![crate::discover::ServiceInfo {
                name: "Mercury".into(),
                state: String::new(),
                image_path: f.env.mercury.state("Mercury").image_path,
            }],
            processes: vec![],
            tomcat_port: None,
            ini_path: f.root.join("xampp-control.ini"),
        },
    )
    .unwrap();
    let path = crate::component_power::journal_path(&f.work, "mercury");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"off\"", "\"turning_off\"");
    std::fs::write(&path, text).unwrap();
    f.recover().unwrap();
    assert_eq!(f.mercury_state(), (StartType::Automatic, true));
}

#[test]
fn recover_leaves_a_bat_file_that_was_edited_since() {
    let f = Fixture::new(false, false);
    f.fail_at("verified");
    let mut opts = f.opts();
    opts.auto_rollback = false;
    f.setup(&opts).unwrap();
    std::fs::write(layout::start_bat_path(&f.root), b"@echo edited\r\n").unwrap();
    f.no_failures();
    let report = f.recover().unwrap();
    assert!(report
        .rollback
        .unwrap()
        .restored
        .iter()
        .any(|r| r.contains(layout::START_BAT) && r.contains("left alone")));
    assert!(layout::start_bat_path(&f.root).is_file());
    assert!(!layout::stop_bat_path(&f.root).exists());
}

#[test]
fn a_rollback_that_cant_stop_mailpit_stays_open_and_keeps_mercury_off() {
    let f = Fixture::new(true, true);
    f.fail_at("verified");
    let mut opts = f.opts();
    opts.auto_rollback = false;
    f.setup(&opts).unwrap();
    f.no_failures();
    f.env.procs.fail_stop.set(true);
    let err = f.recover().err().unwrap().to_string();
    assert!(err.contains("couldn't be stopped"), "{err}");
    // Mercury isn't started over a Mailpit that still holds port 25.
    assert_eq!(f.mercury_state(), (StartType::Disabled, false));
    assert!(journal::open_journal(&f.work).unwrap().is_some());
    assert!(layout::dir(&f.root).is_dir());
    // Once the fault is gone, the same command finishes it.
    f.env.procs.fail_stop.set(false);
    let before = vec!["MercuryMail", "apache", "htdocs", "mysql", "php"];
    f.recover().unwrap();
    let now: Vec<String> = f
        .names()
        .into_iter()
        .filter(|n| !is_failed_dir(n))
        .collect();
    assert_eq!(now, before);
    assert_eq!(f.mercury_state(), (StartType::Automatic, true));
}

#[test]
fn recover_with_nothing_open_says_so_and_a_wrong_folder_is_refused() {
    let f = Fixture::new(false, false);
    assert!(f
        .recover()
        .err()
        .unwrap()
        .to_string()
        .contains("no Mailpit change"));
    f.fail_at("installed");
    let mut opts = f.opts();
    opts.auto_rollback = false;
    f.setup(&opts).unwrap();
    f.no_failures();
    let other = f.base.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let err = setup::recover_on(
        &f.env,
        Some(&other),
        &f.work,
        &other.display().to_string(),
        true,
    )
    .err()
    .unwrap()
    .to_string();
    assert!(err.contains("not"), "{err}");
}

// ---- switch back ---------------------------------------------------------------------------

fn set_up_with_task(f: &Fixture) {
    let mut opts = f.opts();
    opts.start_with_windows = true;
    let report = f.setup(&opts).unwrap();
    assert!(
        matches!(report.outcome, SetupOutcome::Done),
        "{:?}",
        report.outcome
    );
}

#[test]
fn switch_back_stops_mailpit_removes_the_task_turns_mercury_on_and_keeps_the_messages() {
    let f = Fixture::new(true, true);
    set_up_with_task(&f);
    std::fs::write(layout::db_path(&f.root), b"my test mail").unwrap();
    let report = back::switch_back_with(&f.env, &f.common()).unwrap();
    assert!(
        report.mercury_turned_on && report.task_removed,
        "{report:?}"
    );
    assert_eq!(f.running(), 0);
    assert!(f.env.tasks.tasks.borrow().is_empty());
    assert_eq!(f.mercury_state(), (StartType::Automatic, true));
    // Kept, with its messages.
    assert_eq!(
        std::fs::read(layout::db_path(&f.root)).unwrap(),
        b"my test mail"
    );
    assert!(layout::exe(&f.root).is_file());
    let json = layout::load_json(&f.root).unwrap().unwrap();
    assert_eq!(json.task_name, None);
    assert!(!json.mercury_turned_off_by_setup);
    assert_eq!(f.journal_step(), Some(Step::Done));
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert!(
        report.message.contains("Mercury is back on"),
        "{}",
        report.message
    );
    // php.ini is byte for byte what it was.
    f.php_ini_unchanged();
}

#[test]
fn switch_back_leaves_a_mercury_the_user_had_off_alone() {
    let f = Fixture::new(true, true);
    crate::mailpit_update::env::Env::mercury_off(&f.env, &f.root, &f.work).unwrap();
    f.setup(&f.opts()).unwrap();
    let report = back::switch_back_with(&f.env, &f.common()).unwrap();
    assert!(!report.mercury_turned_on);
    assert_eq!(f.mercury_state(), (StartType::Disabled, false));
    assert!(
        report.message.contains("it was left as it is"),
        "{}",
        report.message
    );
}

#[test]
fn switch_back_without_mailpit_refuses() {
    let f = Fixture::new(true, true);
    let err = back::switch_back_with(&f.env, &f.common())
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("isn't set up"), "{err}");
    assert_eq!(f.mercury_state(), (StartType::Automatic, true));
}

#[test]
fn switch_back_never_deletes_a_task_that_isnt_ours() {
    let f = Fixture::new(true, true);
    f.setup(&f.opts()).unwrap();
    f.env
        .tasks
        .put(task::TASK_NAME, r"C:\Windows\System32\calc.exe", "");
    let report = back::switch_back_with(&f.env, &f.common()).unwrap();
    assert!(!report.task_removed);
    assert!(f.env.tasks.tasks.borrow().contains_key(task::TASK_NAME));
    assert!(report.warnings.iter().any(|w| w.contains("calc.exe")));
}

#[test]
fn switch_back_retries_failed_owned_task_deletion_before_restoring_mercury() {
    let f = Fixture::new(true, true);
    set_up_with_task(&f);
    f.env.tasks.fail_delete.set(true);
    assert!(back::switch_back_with(&f.env, &f.common()).is_err());
    assert!(journal::open_journal(&f.work).unwrap().is_some());
    assert!(layout::load_json(&f.root)
        .unwrap()
        .unwrap()
        .task_name
        .is_some());
    assert_eq!(f.mercury_state(), (StartType::Disabled, false));
    f.env.tasks.fail_delete.set(false);
    f.recover().unwrap();
    assert!(f.env.tasks.tasks.borrow().is_empty());
    assert_eq!(f.mercury_state(), (StartType::Automatic, true));
}

#[test]
fn remove_retries_failed_owned_task_deletion_before_deleting_metadata() {
    let f = Fixture::new(false, false);
    set_up_with_task(&f);
    control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    f.env.tasks.fail_delete.set(true);
    assert!(back::remove_with(&f.env, &f.common()).is_err());
    assert!(journal::open_journal(&f.work).unwrap().is_some());
    assert!(layout::json_path(&f.root).is_file());
    f.env.tasks.fail_delete.set(false);
    f.recover().unwrap();
    assert!(f.env.tasks.tasks.borrow().is_empty());
    assert!(!layout::json_path(&f.root).exists());
}

#[test]
fn an_interrupted_switch_back_is_finished_by_recover() {
    for step in ["switch_back_stopped", "switch_back_task_removed"] {
        let f = Fixture::new(true, true);
        set_up_with_task(&f);
        f.fail_at(step);
        let err = back::switch_back_with(&f.env, &f.common())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains(step), "{err}");
        assert!(journal::open_journal(&f.work).unwrap().is_some());
        f.no_failures();
        let recovered = f.recover().unwrap();
        assert_eq!(recovered.action, "finished", "{step}");
        assert_eq!(f.mercury_state(), (StartType::Automatic, true), "{step}");
        assert_eq!(f.running(), 0);
        assert!(f.env.tasks.tasks.borrow().is_empty());
        assert_eq!(f.journal_step(), Some(Step::Done));
    }
}

// ---- remove ---------------------------------------------------------------------------------

#[test]
fn remove_deletes_only_what_mailpit_json_lists_and_the_two_bat_files() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    std::fs::write(layout::db_path(&f.root), b"mail").unwrap();
    std::fs::write(layout::log_path(&f.root), b"log").unwrap();
    let report = back::remove_with(&f.env, &f.common()).unwrap();
    assert!(
        report.message.contains("Mailpit was removed"),
        "{}",
        report.message
    );
    assert!(!layout::dir(&f.root).exists());
    assert!(!layout::start_bat_path(&f.root).exists());
    assert!(!layout::stop_bat_path(&f.root).exists());
    assert_eq!(f.names(), vec!["apache", "htdocs", "mysql", "php"]);
    assert_eq!(f.journal_step(), Some(Step::Done));
}

#[test]
fn remove_refuses_while_mailpit_runs() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    let err = back::remove_with(&f.env, &f.common())
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("Stop it first"), "{err}");
    assert!(layout::exe(&f.root).is_file());
}

#[test]
fn remove_refuses_and_deletes_nothing_when_the_folder_holds_something_else() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    std::fs::write(layout::dir(&f.root).join("my-notes.txt"), b"keep").unwrap();
    std::fs::write(layout::data_dir(&f.root).join("backup.sql"), b"keep").unwrap();
    let err = back::remove_with(&f.env, &f.common())
        .err()
        .unwrap()
        .to_string();
    assert!(
        err.contains("my-notes.txt") && err.contains("data\\backup.sql"),
        "{err}"
    );
    assert!(layout::exe(&f.root).is_file());
    assert!(layout::start_bat_path(&f.root).is_file());
    assert!(layout::dir(&f.root).join("my-notes.txt").is_file());
}

#[test]
fn remove_keeps_a_bat_file_that_was_edited() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    std::fs::write(layout::stop_bat_path(&f.root), b"@echo mine\r\n").unwrap();
    let report = back::remove_with(&f.env, &f.common()).unwrap();
    assert!(layout::stop_bat_path(&f.root).is_file());
    assert!(report.kept.iter().any(|k| k.contains(layout::STOP_BAT)));
    assert!(!layout::start_bat_path(&f.root).exists());
}

#[test]
fn remove_tells_you_when_mercury_is_still_off() {
    let f = Fixture::new(true, true);
    f.setup(&f.opts()).unwrap();
    control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    let report = back::remove_with(&f.env, &f.common()).unwrap();
    assert!(
        report.message.contains("Mercury is still turned off"),
        "{}",
        report.message
    );
}

#[test]
fn remove_needs_the_typed_folder() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    let mut c = f.common();
    c.typed_root = "";
    assert!(back::remove_with(&f.env, &c).is_err());
    assert!(layout::exe(&f.root).is_file());
}

#[test]
fn an_interrupted_remove_is_finished_by_recover() {
    for step in ["remove_task", "remove_bats", "remove_files"] {
        let f = Fixture::new(false, false);
        f.setup(&f.opts()).unwrap();
        control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
        f.fail_at(step);
        assert!(back::remove_with(&f.env, &f.common()).is_err(), "{step}");
        f.no_failures();
        let recovered = f.recover().unwrap();
        assert_eq!(recovered.action, "finished", "{step}");
        assert!(!layout::dir(&f.root).exists(), "{step}");
        assert!(!layout::start_bat_path(&f.root).exists(), "{step}");
        assert_eq!(
            f.names(),
            vec!["apache", "htdocs", "mysql", "php"],
            "{step}"
        );
    }
}

// ---- start, stop, the task switch ------------------------------------------------------------

#[test]
fn start_runs_mailpit_detached_and_stop_ends_only_its_exact_path() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    assert_eq!(f.running(), 0);
    // A Mailpit in a look-alike folder is not ours.
    let other = f.root.join("mailpit-previous-1.33.0").join("mailpit.exe");
    f.env.procs.add(&other);
    let started = control::start_with(&f.env, Some(&f.root), &f.work).unwrap();
    assert!(started.changed, "{}", started.message);
    assert_eq!(started.info.unwrap().version, "1.34.0");
    assert_eq!(f.running(), 1);
    // Already running: nothing started twice.
    let again = control::start_with(&f.env, Some(&f.root), &f.work).unwrap();
    assert!(!again.changed);
    assert_eq!(f.running(), 1);
    let stopped = control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    assert!(stopped.changed);
    assert_eq!(f.running(), 0);
    assert_eq!(f.env.procs.count(&other), 1, "the look-alike was ended");
    let nothing = control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    assert!(!nothing.changed);
    // No production-write authorization was involved and none asked.
    assert!(f
        .env
        .elevation_asked
        .borrow()
        .iter()
        .all(|a| !a.contains("Starting")));
}

#[test]
fn start_refuses_when_a_port_is_held_by_another_program() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    f.env
        .others
        .borrow_mut()
        .insert(25, (555, PathBuf::from(r"C:\x\smtpd.exe")));
    let err = control::start_with(&f.env, Some(&f.root), &f.work)
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("PID 555 (smtpd.exe)"), "{err}");
    assert_eq!(f.running(), 0);
}

#[test]
fn with_the_task_start_runs_the_task_and_stop_ends_it() {
    let f = Fixture::new(false, false);
    set_up_with_task(&f);
    control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    assert!(f
        .env
        .tasks
        .calls
        .borrow()
        .iter()
        .any(|c| c == &format!("end {}", task::TASK_NAME)));
    // Start goes through the task, which needs administrator rights; the
    // fake machine starts the program when the task is run.
    let started = control::start_with(&f.env, Some(&f.root), &f.work).unwrap();
    assert!(started.changed);
    assert!(f
        .env
        .tasks
        .calls
        .borrow()
        .iter()
        .any(|c| c.starts_with("run ")));
    assert!(f
        .env
        .elevation_asked
        .borrow()
        .iter()
        .any(|a| a.contains("Starting Mailpit through its Start with Windows task")));
    // Without administrator rights it refuses before running anything.
    let f2 = Fixture::new(false, false);
    set_up_with_task(&f2);
    control::stop_with(&f2.env, Some(&f2.root), &f2.work).unwrap();
    f2.env.elevated.set(false);
    let calls_before = f2.env.tasks.calls.borrow().len();
    assert!(control::start_with(&f2.env, Some(&f2.root), &f2.work).is_err());
    assert_eq!(f2.env.tasks.calls.borrow().len(), calls_before);
}

#[test]
fn start_and_stop_without_mailpit_refuse() {
    let f = Fixture::new(false, false);
    assert!(control::start_with(&f.env, Some(&f.root), &f.work)
        .err()
        .unwrap()
        .to_string()
        .contains("isn't set up"));
    assert!(control::stop_with(&f.env, Some(&f.root), &f.work).is_err());
}

#[test]
fn task_on_registers_and_task_off_removes_without_touching_the_running_state() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    let on = control::task_on(&f.env, &f.common()).unwrap();
    assert!(on.message.contains("running now as you"), "{}", on.message);
    assert!(f.env.tasks.tasks.borrow().contains_key(task::TASK_NAME));
    assert_eq!(
        layout::load_json(&f.root)
            .unwrap()
            .unwrap()
            .task_name
            .as_deref(),
        Some(task::TASK_NAME)
    );
    let calls = f.env.calls.borrow().join("\n");
    assert!(calls.contains("grant"), "{calls}");
    let off = control::task_off(&f.env, &f.common()).unwrap();
    assert!(
        off.changed && off.message.contains("keeps running"),
        "{}",
        off.message
    );
    assert!(f.env.tasks.tasks.borrow().is_empty());
    assert_eq!(f.running(), 1, "Mailpit's running state changed");
    assert_eq!(layout::load_json(&f.root).unwrap().unwrap().task_name, None);
    let again = control::task_off(&f.env, &f.common()).unwrap();
    assert!(!again.changed);
}

#[test]
fn the_task_switch_needs_authorization_and_administrator_rights() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    let mut c = f.common();
    c.allow_production_writes = false;
    assert!(control::task_on(&f.env, &c).is_err());
    f.env.elevated.set(false);
    assert!(control::task_on(&f.env, &f.common())
        .err()
        .unwrap()
        .to_string()
        .contains("administrator"));
    assert!(f.env.tasks.tasks.borrow().is_empty());
}

#[test]
fn task_off_never_deletes_a_task_that_isnt_ours() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    f.env
        .tasks
        .put(task::TASK_NAME, r"C:\Windows\System32\calc.exe", "");
    let err = control::task_off(&f.env, &f.common())
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("left alone"), "{err}");
    assert!(f.env.tasks.tasks.borrow().contains_key(task::TASK_NAME));
}

#[test]
fn task_on_refuses_to_replace_another_programs_task() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    f.env.tasks.put(task::TASK_NAME, r"C:\tools\other.exe", "");
    let err = control::task_on(&f.env, &f.common())
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("other.exe"), "{err}");
    assert_eq!(
        f.env.tasks.tasks.borrow()[task::TASK_NAME].command,
        r"C:\tools\other.exe"
    );
}

// ---- the check -------------------------------------------------------------------------------

#[test]
fn the_check_reads_what_is_running_in_words_and_warns_about_php() {
    let f = Fixture::new(true, true);
    let before = check::check_with(&f.env, &f.root, &f.work, None);
    assert_eq!(before.status, "Mailpit isn't set up.");
    assert!(before.mercury.is_some());
    f.setup(&f.opts()).unwrap();
    let c = check::check_with(&f.env, &f.root, &f.work, None);
    assert_eq!(
        c.status,
        "Mailpit 1.34.0 is running. It catches mail sent to port 25. 1 message."
    );
    assert!(c.smtp_is_mailpit);
    assert_eq!(c.running.len(), 1);
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    assert_eq!(c.pinned, vec!["1.34.0"]);
    assert_eq!(c.open_change, None);
    // PHP pointed somewhere else.
    std::fs::write(
        f.root.join("php").join("php.ini"),
        "SMTP = mail.example.com\r\nsmtp_port = 587\r\n",
    )
    .unwrap();
    let c = check::check_with(&f.env, &f.root, &f.work, None);
    assert!(
        c.warnings
            .iter()
            .any(|w| w.starts_with("PHP sends mail to mail.example.com:587, not to Mailpit")),
        "{:?}",
        c.warnings
    );
    // Stopped.
    control::stop_with(&f.env, Some(&f.root), &f.work).unwrap();
    let c = check::check_with(&f.env, &f.root, &f.work, None);
    assert_eq!(c.status, "Mailpit 1.34.0 is installed but stopped.");
}

#[test]
fn the_check_reports_a_task_that_runs_something_else_and_writes_nothing() {
    let f = Fixture::new(false, false);
    f.setup(&f.opts()).unwrap();
    f.env
        .tasks
        .put(task::TASK_NAME, r"C:\Windows\System32\calc.exe", "");
    let names_before = f.names();
    let calls_before = f.env.tasks.calls.borrow().len();
    let work_before = names(&f.work);
    let c = check::check_with(&f.env, &f.root, &f.work, None);
    assert!(
        c.warnings.iter().any(|w| w.contains("calc.exe")),
        "{:?}",
        c.warnings
    );
    assert_eq!(f.names(), names_before);
    assert_eq!(f.env.tasks.calls.borrow().len(), calls_before);
    assert_eq!(names(&f.work), work_before);
}

#[test]
fn the_check_names_the_program_holding_port_25() {
    let f = Fixture::new(false, false);
    f.env
        .others
        .borrow_mut()
        .insert(25, (77, PathBuf::from(r"C:\x\smtpd.exe")));
    let c = check::check_with(&f.env, &f.root, &f.work, None);
    assert_eq!(c.smtp.holder_words.as_deref(), Some("PID 77 (smtpd.exe)"));
}

#[test]
fn the_check_says_when_a_change_is_unfinished() {
    let f = Fixture::new(false, false);
    f.fail_at("installed");
    let mut opts = f.opts();
    opts.auto_rollback = false;
    f.setup(&opts).unwrap();
    let c = check::check_with(&f.env, &f.root, &f.work, None);
    assert!(c.open_change.unwrap().contains("setting up Mailpit"));
}
