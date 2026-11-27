//! The read-only Mailpit check, and the test start the set up and the update
//! use (docs/SERVERS_AND_MAILPIT_PLAN.md §2.5).
//!
//! The check writes nothing. The test start runs a staged `mailpit.exe` on
//! two free loopback ports with a temporary database in the work folder, as a
//! program tied to this app, and ends it again.
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::env::Env;
use super::layout::{self, Ports};
use super::probe::{self, Info};
use super::task::{self, TaskInfo};
use crate::component_power::ComponentCheck;
use crate::error::{MigrateError, Result};
use crate::filezilla_update::verify::{PortHolder, PortProgram};
use crate::module_process::Running;

/// How long a freshly started Mailpit gets to answer.
pub const START_WAIT: Duration = Duration::from_secs(15);
const POLL_STEP: Duration = Duration::from_millis(500);

/// Polls `f` until it is true or `total` has gone by (counted by the pauses,
/// so a fake that doesn't sleep finishes at once).
pub fn poll(env: &dyn Env, total: Duration, mut f: impl FnMut() -> bool) -> bool {
    let mut waited = Duration::ZERO;
    loop {
        if f() {
            return true;
        }
        if waited >= total {
            return false;
        }
        env.pause(POLL_STEP);
        waited += POLL_STEP;
    }
}

/// `PID 123 (mercury.exe)`, from the program's path when it is known.
pub fn describe_program(p: &PortProgram) -> String {
    match p
        .exe
        .as_deref()
        .and_then(|e| e.rsplit(['\\', '/']).next())
        .filter(|n| !n.is_empty())
    {
        Some(name) => format!("PID {} ({name})", p.pid),
        None => format!("PID {}", p.pid),
    }
}

/// Who holds a port, in words; `None` when nobody does.
pub fn holder_words(holder: &PortHolder) -> Option<String> {
    match holder {
        PortHolder::Nobody => None,
        PortHolder::Unknown => {
            Some("an unknown program (the list of listening programs couldn't be read)".to_owned())
        }
        PortHolder::Programs(list) => Some(
            list.iter()
                .map(describe_program)
                .collect::<Vec<_>>()
                .join(", "),
        ),
    }
}

// ---- php.ini ----------------------------------------------------------------

/// What `php.ini` says about how `mail()` sends.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct PhpRouting {
    pub ini_found: bool,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<u16>,
    pub sendmail_path: Option<String>,
    /// Set when `mail()` wouldn't reach Mailpit.
    pub warning: Option<String>,
}

/// The last value of each of `SMTP`, `smtp_port` and `sendmail_path` set in
/// `text` (PHP uses the last one), without quotes or trailing comments.
pub fn parse_php_ini(text: &str) -> (Option<String>, Option<String>, Option<String>) {
    let (mut smtp, mut port, mut sendmail) = (None, None, None);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with([';', '#', '[']) {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let value = if let Some(rest) = value.strip_prefix('"') {
            rest.split('"').next().unwrap_or("").to_owned()
        } else {
            value.split(';').next().unwrap_or("").trim().to_owned()
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "smtp" => smtp = Some(value),
            "smtp_port" => port = Some(value),
            "sendmail_path" => sendmail = Some(value),
            _ => {}
        }
    }
    (smtp, port, sendmail)
}

/// Whether `host` is this computer's own IPv4 loopback as PHP on Windows
/// reaches it: PHP 8.2's `mail()` connects to `127.0.0.1` for `localhost`
/// (R1, docs/SERVERS_AND_MAILPIT_PLAN.md), which is where Mailpit listens.
fn is_local_host(host: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    host == "localhost" || host == "127.0.0.1"
}

/// Reads `<xampp>\php\php.ini` and judges it against Mailpit's SMTP port.
pub fn php_routing(root: &Path, mailpit_smtp_port: u16) -> PhpRouting {
    let ini = root.join("php").join("php.ini");
    let Ok((text, _)) = crate::error::read_text_file(&ini) else {
        return PhpRouting::default();
    };
    let (host, port, sendmail) = parse_php_ini(&text);
    let port_number = port.as_deref().and_then(|p| p.trim().parse::<u16>().ok());
    let sendmail = sendmail.filter(|s| !s.trim().is_empty());
    let host_or_default = host.clone().unwrap_or_else(|| "localhost".to_owned());
    let port_or_default = port_number.unwrap_or(25);
    let warning = if let Some(path) = &sendmail {
        Some(format!(
            "php.ini sets sendmail_path ({path}), so PHP may send mail through that program, not to Mailpit."
        ))
    } else if !is_local_host(&host_or_default) || port_or_default != mailpit_smtp_port {
        Some(format!(
            "PHP sends mail to {host_or_default}:{port_or_default}, not to Mailpit (which listens on \
             127.0.0.1:{mailpit_smtp_port})."
        ))
    } else {
        None
    };
    PhpRouting {
        ini_found: true,
        smtp_host: host,
        smtp_port: port_number,
        sendmail_path: sendmail,
        warning,
    }
}

// ---- the check --------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct InstalledMailpit {
    pub version: String,
    pub sha256: String,
    pub dir: PathBuf,
    pub exe_present: bool,
    pub ports: Ports,
    pub task_name: Option<String>,
    pub mercury_turned_off_by_setup: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PortStatus {
    pub port: u16,
    pub holder: PortHolder,
    /// In words; `None` when nobody holds it.
    pub holder_words: Option<String>,
    /// The SMTP greeting (SMTP port only).
    pub banner: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskStatus {
    pub name: String,
    pub info: TaskInfo,
    /// It runs this install's `mailpit.exe`.
    pub ours: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MailpitCheck {
    pub xampp_root: PathBuf,
    pub installed: Option<InstalledMailpit>,
    /// A problem reading what is installed (a damaged `mailpit.json`).
    pub problem: Option<String>,
    /// Programs whose image is exactly this install's `mailpit.exe`.
    pub running: Vec<Running>,
    pub smtp: PortStatus,
    pub http: PortStatus,
    /// `/api/v1/info`, when Mailpit answers.
    pub health: Option<Info>,
    /// Whether what answers on the SMTP port greets as Mailpit.
    pub smtp_is_mailpit: bool,
    pub task: Option<TaskStatus>,
    pub task_problem: Option<String>,
    pub mercury: Option<ComponentCheck>,
    pub php_routing: PhpRouting,
    /// Pinned versions, newest first.
    pub pinned: Vec<String>,
    /// An unfinished set up, switch back or remove.
    pub open_change: Option<String>,
    /// One plain sentence.
    pub status: String,
    pub warnings: Vec<String>,
}

fn port_status(env: &dyn Env, port: u16, with_banner: bool) -> PortStatus {
    let holder = env.probe().holder(port);
    let banner = if with_banner {
        env.probe().banner(port)
    } else {
        None
    };
    PortStatus {
        port,
        holder_words: holder_words(&holder),
        holder,
        banner,
    }
}

/// Everything about Mailpit in `root`, read-only.
pub fn check_with(
    env: &dyn Env,
    root: &Path,
    work: &Path,
    test_ports: Option<Ports>,
) -> MailpitCheck {
    let mut warnings = Vec::new();
    let (json, problem) = match layout::load_json(root) {
        Ok(j) => (j, None),
        Err(e) => (None, Some(e.to_string())),
    };
    let exe = layout::exe(root);
    let installed = json.as_ref().map(|j| InstalledMailpit {
        version: j.version.clone(),
        sha256: j.sha256.clone(),
        dir: layout::dir(root),
        exe_present: exe.is_file(),
        ports: j.ports(),
        task_name: j.task_name.clone(),
        mercury_turned_off_by_setup: j.mercury_turned_off_by_setup,
    });
    let ports = json
        .as_ref()
        .map(|j| j.ports())
        .or(test_ports)
        .unwrap_or_default();
    let running = match env.processes().find(&exe) {
        Ok(r) => r,
        Err(e) => {
            warnings.push(format!("The running programs couldn't be listed ({e})."));
            Vec::new()
        }
    };
    let smtp = port_status(env, ports.smtp, true);
    let http = port_status(env, ports.http, false);
    let health = env.info(ports.http);
    let smtp_is_mailpit = smtp.banner.as_deref().is_some_and(probe::is_mailpit_banner);

    let name = json
        .as_ref()
        .and_then(|j| j.task_name.clone())
        .unwrap_or_else(|| task::TASK_NAME.to_owned());
    let (task, task_problem) = match env.tasks().query(&name) {
        Ok(Some(info)) => {
            let ours = task::is_ours(&info, root);
            (
                Some(TaskStatus {
                    name: name.clone(),
                    info,
                    ours,
                }),
                None,
            )
        }
        Ok(None) => (None, None),
        Err(e) => (None, Some(e.to_string())),
    };
    if let Some(t) = &task {
        if !t.ours {
            warnings.push(format!(
                "The scheduled task {} runs {}, not this install's Mailpit. It is left alone.",
                t.name, t.info.command
            ));
        } else if !t.info.enabled {
            warnings.push("The Start with Windows task exists but is disabled.".to_owned());
        } else if t
            .info
            .last_result
            .as_deref()
            .is_some_and(|r| !matches!(r.trim(), "0" | "267009" | "267011" | "267008"))
        {
            warnings.push(format!(
                "The Start with Windows task's last result was {}.",
                t.info.last_result.as_deref().unwrap_or("")
            ));
        }
    }
    if let Some(e) = &task_problem {
        warnings.push(format!("The scheduled task couldn't be read ({e})."));
    }

    let mercury = match env.mercury_check(root, work) {
        Ok(m) => m,
        Err(e) => {
            warnings.push(format!("Mercury couldn't be checked ({e})."));
            None
        }
    };

    let php_routing = php_routing(root, ports.smtp);
    if installed.is_some() {
        if let Some(w) = &php_routing.warning {
            warnings.push(w.clone());
        }
    }
    if let Some(i) = &installed {
        if !i.exe_present {
            warnings.push("mailpit.json is there but mailpit.exe isn't.".to_owned());
        }
    }
    if let Some(p) = &problem {
        warnings.push(p.clone());
    }
    if installed.is_some() && running.is_empty() {
        if let Some(who) = &smtp.holder_words {
            if !smtp_is_mailpit {
                warnings.push(format!(
                    "Port {} is held by {who}, so Mailpit can't catch mail until that stops.",
                    ports.smtp
                ));
            }
        }
        if let Some(who) = &http.holder_words {
            warnings.push(format!(
                "Port {} is held by {who}, so Mailpit can't open its web page until that stops.",
                ports.http
            ));
        }
    }

    let open_change = match super::journal::load_journal(work) {
        Ok(Some(j)) if j.is_open() => Some(super::journal::describe(&j)),
        Ok(_) => None,
        Err(e) => Some(e.to_string()),
    };
    if let Some(c) = &open_change {
        warnings.push(format!("An earlier change isn't finished: {c}."));
    }
    let pinned = super::release::load_pinned(work)
        .into_iter()
        .map(|p| p.version)
        .collect();

    let status = status_line(installed.as_ref(), &running, health.as_ref(), ports);
    MailpitCheck {
        xampp_root: root.to_path_buf(),
        installed,
        problem,
        running,
        smtp,
        http,
        health,
        smtp_is_mailpit,
        task,
        task_problem,
        mercury,
        php_routing,
        pinned,
        open_change,
        status,
        warnings,
    }
}

/// "Mailpit 1.34.0 is running. It catches mail sent to port 25. 12 messages."
/// or "Mailpit is installed but stopped." or "Mailpit isn't set up."
pub fn status_line(
    installed: Option<&InstalledMailpit>,
    running: &[Running],
    health: Option<&Info>,
    ports: Ports,
) -> String {
    let Some(i) = installed else {
        return "Mailpit isn't set up.".to_owned();
    };
    if running.is_empty() && health.is_none() {
        return format!("Mailpit {} is installed but stopped.", i.version);
    }
    let version = health.map_or(i.version.as_str(), |h| h.version.as_str());
    let mut text = format!(
        "Mailpit {version} is running. It catches mail sent to port {}.",
        ports.smtp
    );
    if let Some(h) = health {
        text.push_str(&format!(
            " {} message{}.",
            h.messages,
            if h.messages == 1 { "" } else { "s" }
        ));
    }
    text
}

/// [`check_with`] against this machine.
pub fn check(root: &Path, work: &Path) -> MailpitCheck {
    check_with(&super::env::LiveEnv::new(work), root, work, None)
}

// ---- the test start -----------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct TestStart {
    pub version: String,
    pub smtp_port: u16,
    pub http_port: u16,
    /// Messages Mailpit held after the one test message.
    pub messages: u64,
}

/// Runs `exe` on two free loopback ports with a temporary database, checks
/// that it reports `expected_version`, greets as Mailpit, and takes one test
/// message, then ends it. The XAMPP folder is not touched.
pub fn test_start(
    env: &dyn Env,
    work: &Path,
    exe: &Path,
    expected_version: &str,
) -> Result<TestStart> {
    let (smtp, http) = env.free_ports()?;
    let ports = Ports { smtp, http };
    let dir = work
        .join("mailpit-test")
        .join(format!("{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir)?;
    let args = layout::build_args(ports, &dir.join("test.db"), &dir.join("test.log"));
    crate::jobs::report_progress("Test-starting Mailpit on free ports");
    let outcome = (|| {
        let mut owned = env.start_owned(exe, &args, &dir)?;
        let result = test_answers(env, ports, expected_version, &mut *owned);
        let stopped = owned.stop();
        let info = result?;
        stopped?;
        Ok(TestStart {
            version: info.version,
            smtp_port: smtp,
            http_port: http,
            messages: info.messages,
        })
    })();
    // The database can still be held for a moment; a leftover is only a file
    // in the work folder.
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

fn test_answers(
    env: &dyn Env,
    ports: Ports,
    expected_version: &str,
    owned: &mut dyn super::env::OwnedMailpit,
) -> Result<Info> {
    let mut ended: Option<String> = None;
    let mut info = None;
    let answered = poll(env, START_WAIT, || {
        if let Some(why) = owned.exited() {
            ended = Some(why);
            return true;
        }
        info = env.info(ports.http);
        info.is_some()
    });
    if let Some(why) = ended {
        return Err(MigrateError::GateBlocked(format!(
            "the test copy of Mailpit ended on its own ({why}) before it answered; it isn't used"
        )));
    }
    let Some(info) = info.filter(|_| answered) else {
        return Err(MigrateError::GateBlocked(format!(
            "the test copy of Mailpit didn't answer on 127.0.0.1:{} within {} seconds; it isn't used",
            ports.http,
            START_WAIT.as_secs()
        )));
    };
    if info.version != layout::normalize_version(expected_version) {
        return Err(MigrateError::GateBlocked(format!(
            "the program says it is Mailpit {}, but the pinned release is {}; it isn't used",
            info.version,
            layout::normalize_version(expected_version)
        )));
    }
    if !env
        .probe()
        .banner(ports.smtp)
        .as_deref()
        .is_some_and(probe::is_mailpit_banner)
    {
        return Err(MigrateError::GateBlocked(format!(
            "the test copy of Mailpit didn't greet as Mailpit on 127.0.0.1:{}; it isn't used",
            ports.smtp
        )));
    }
    env.send_test_mail(ports.smtp, "XAMPP Toolbox test message")
        .map_err(|e| {
            MigrateError::GateBlocked(format!(
                "the test copy of Mailpit wouldn't take a test message ({e}); it isn't used"
            ))
        })?;
    let after = env.info(ports.http).ok_or_else(|| {
        MigrateError::GateBlocked(
            "the test copy of Mailpit stopped answering after the test message".into(),
        )
    })?;
    if after.messages != 1 {
        return Err(MigrateError::GateBlocked(format!(
            "the test copy of Mailpit holds {} messages after one test message, not 1; it isn't used",
            after.messages
        )));
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailpit_update::env::fake::FakeEnv;

    #[test]
    fn php_ini_values_are_read_last_one_wins_without_comments() {
        let ini = "[mail function]\r\n; SMTP = nope\r\nSMTP = localhost\r\nsmtp_port = 25\r\n\
                   ;sendmail_path =\r\nSMTP = \"mail.example.com\" ; comment\r\nsmtp_port=2525 ; x\r\n";
        let (host, port, sendmail) = parse_php_ini(ini);
        assert_eq!(host.as_deref(), Some("mail.example.com"));
        assert_eq!(port.as_deref(), Some("2525"));
        assert_eq!(sendmail, None);
    }

    fn root_with_ini(ini: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("xt-mp-chk-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("php")).unwrap();
        std::fs::write(root.join("php").join("php.ini"), ini).unwrap();
        root
    }

    #[test]
    fn stock_xampp_mail_settings_reach_mailpit() {
        let root = root_with_ini("SMTP = localhost\r\nsmtp_port = 25\r\n;sendmail_path =\r\n");
        let r = php_routing(&root, 25);
        assert!(r.ini_found);
        assert_eq!(r.warning, None);
        assert_eq!(r.smtp_host.as_deref(), Some("localhost"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mail_settings_that_miss_mailpit_warn_in_words() {
        let root = root_with_ini("SMTP = mail.example.com\r\nsmtp_port = 587\r\n");
        let w = php_routing(&root, 25).warning.unwrap();
        assert_eq!(
            w,
            "PHP sends mail to mail.example.com:587, not to Mailpit (which listens on 127.0.0.1:25)."
        );
        let _ = std::fs::remove_dir_all(&root);
        let root = root_with_ini("SMTP = ::1\r\nsmtp_port = 25\r\n");
        assert!(php_routing(&root, 25).warning.is_some());
        let _ = std::fs::remove_dir_all(&root);
        let root = root_with_ini("sendmail_path = \"C:\\x\\sendmail.exe -t\"\r\n");
        assert!(php_routing(&root, 25)
            .warning
            .unwrap()
            .contains("sendmail_path"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_php_ini_means_no_routing_info() {
        let root = std::env::temp_dir().join(format!("xt-mp-chk-{:016x}", rand::random::<u64>()));
        assert_eq!(php_routing(&root, 25), PhpRouting::default());
    }

    #[test]
    fn holders_are_named_by_program_and_pid() {
        let h = PortHolder::Programs(vec![
            PortProgram {
                pid: 412,
                exe: Some(r"C:\xampp\MercuryMail\mercury.exe".into()),
            },
            PortProgram { pid: 9, exe: None },
        ]);
        assert_eq!(holder_words(&h).unwrap(), "PID 412 (mercury.exe), PID 9");
        assert_eq!(holder_words(&PortHolder::Nobody), None);
        assert!(holder_words(&PortHolder::Unknown)
            .unwrap()
            .contains("unknown"));
    }

    #[test]
    fn the_status_reads_as_a_sentence() {
        let installed = InstalledMailpit {
            version: "1.34.0".into(),
            sha256: String::new(),
            dir: PathBuf::new(),
            exe_present: true,
            ports: Ports::default(),
            task_name: None,
            mercury_turned_off_by_setup: false,
        };
        let info = Info {
            version: "1.34.0".into(),
            messages: 12,
            unread: 3,
            database_size: 0,
        };
        let running = vec![Running {
            pid: 1,
            exe: PathBuf::new(),
        }];
        assert_eq!(
            status_line(Some(&installed), &running, Some(&info), Ports::default()),
            "Mailpit 1.34.0 is running. It catches mail sent to port 25. 12 messages."
        );
        assert_eq!(
            status_line(Some(&installed), &[], None, Ports::default()),
            "Mailpit 1.34.0 is installed but stopped."
        );
        assert_eq!(
            status_line(None, &[], None, Ports::default()),
            "Mailpit isn't set up."
        );
    }

    fn work() -> PathBuf {
        let w = std::env::temp_dir().join(format!("xt-mp-w-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&w).unwrap();
        w
    }

    #[test]
    fn the_test_start_answers_takes_a_message_and_ends() {
        let w = work();
        let root = PathBuf::from(r"C:\fake\xampp");
        let env = FakeEnv::new(&root, false, false);
        let exe = w.join("mailpit.exe");
        let got = test_start(&env, &w, &exe, "1.34.0").unwrap();
        assert_eq!(got.version, "1.34.0");
        assert_eq!(got.messages, 1);
        assert_eq!((got.smtp_port, got.http_port), (41025, 48025));
        let _ = std::fs::remove_dir_all(&w);
    }

    #[test]
    fn a_test_copy_that_never_answers_is_refused() {
        let w = work();
        let env = FakeEnv::new(Path::new(r"C:\fake\xampp"), false, false);
        env.never_answers.set(true);
        let err = test_start(&env, &w, &w.join("mailpit.exe"), "1.34.0")
            .unwrap_err()
            .to_string();
        assert!(err.contains("didn't answer"), "{err}");
        let _ = std::fs::remove_dir_all(&w);
    }

    #[test]
    fn a_test_copy_of_the_wrong_version_is_refused() {
        let w = work();
        let env = FakeEnv::new(Path::new(r"C:\fake\xampp"), false, false);
        let exe = w.join("mailpit.exe");
        *env.version.borrow_mut() = "1.33.0".into();
        let err = test_start(&env, &w, &exe, "1.34.0")
            .unwrap_err()
            .to_string();
        assert!(err.contains("pinned release is 1.34.0"), "{err}");
        let _ = std::fs::remove_dir_all(&w);
    }

    #[test]
    fn a_test_copy_that_refuses_the_message_is_refused() {
        let w = work();
        let env = FakeEnv::new(Path::new(r"C:\fake\xampp"), false, false);
        let exe = w.join("mailpit.exe");
        env.fail_op("send_test_mail_owned");
        let err = test_start(&env, &w, &exe, "1.34.0")
            .unwrap_err()
            .to_string();
        assert!(err.contains("wouldn't take a test message"), "{err}");
        let _ = std::fs::remove_dir_all(&w);
    }
}
