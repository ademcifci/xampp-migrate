//! Everything the Mailpit set up, switch back and checks need from the
//! machine, behind one trait so they are tested against a fake and never
//! start a real program, register a real task, bind a port or change a real
//! service. [`LiveEnv`] is the real one; its real parts are proven on a
//! Windows VM and in the real run on a copy, not in unit tests.
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use super::probe::{self, Info};
use super::task::{Schtasks, TaskScheduler};
use crate::component_power::{ComponentCheck, PowerReport};
use crate::component_service::WindowsServices;
use crate::error::{MigrateError, Result};
use crate::filezilla_update::verify::{BannerProbe, TcpBanner};
use crate::module_process::{LiveProcesses, ProcessControl};

/// A Mailpit this app started for a test, tied to the app: it can't outlive
/// it holding a port.
pub trait OwnedMailpit {
    /// Why the program has already ended, if it has.
    fn exited(&mut self) -> Option<String>;
    /// Ends it and waits for it to be gone.
    fn stop(&mut self) -> Result<()>;
}

pub trait Env {
    fn processes(&self) -> &dyn ProcessControl;
    fn tasks(&self) -> &dyn TaskScheduler;
    /// SMTP greetings and who holds a port (B7's reader).
    fn probe(&self) -> &dyn BannerProbe;
    /// `GET /api/v1/info` on loopback.
    fn info(&self, http_port: u16) -> Option<Info>;
    /// One test message over SMTP to `127.0.0.1:<smtp_port>`.
    fn send_test_mail(&self, smtp_port: u16, subject: &str) -> Result<()>;
    /// The same message sent by PHP's own `mail()`, with the live `php.ini`.
    fn php_mail_test(&self, root: &Path, smtp_port: u16, subject: &str) -> Result<()>;
    fn start_owned(&self, exe: &Path, args: &[String], cwd: &Path)
        -> Result<Box<dyn OwnedMailpit>>;
    /// Two free loopback ports for a test start.
    fn free_ports(&self) -> Result<(u16, u16)>;
    /// Mercury's state (B1); `None` when there is no `MercuryMail` folder.
    fn mercury_check(&self, root: &Path, work: &Path) -> Result<Option<ComponentCheck>>;
    /// B1's Turn off for Mercury, with its own journal.
    fn mercury_off(&self, root: &Path, work: &Path) -> Result<PowerReport>;
    /// B1's Turn back on for Mercury.
    fn mercury_on(&self, root: &Path, work: &Path) -> Result<PowerReport>;
    /// Lets Local Service change `dir` and what is made in it.
    fn grant_local_service(&self, dir: &Path) -> Result<()>;
    fn require_elevated(&self, action: &str) -> Result<()>;
    /// Records that this work folder is the one changing this install.
    fn claim_install(&self, root: &Path, work: &Path) -> Result<()>;
    /// Called after each journalled step; a failure here is handled exactly
    /// like a failure of the step (the live one never fails). Tests use it to
    /// fail or "crash" at a chosen step.
    fn checkpoint(&self, _name: &str) -> Result<()> {
        Ok(())
    }
    fn pause(&self, d: Duration);
}

pub struct LiveEnv {
    processes: LiveProcesses,
    tasks: Schtasks,
    probe: TcpBanner,
    services: WindowsServices,
}

impl LiveEnv {
    pub fn new(work: &Path) -> Self {
        Self {
            processes: LiveProcesses,
            tasks: Schtasks {
                scratch: work.to_path_buf(),
            },
            probe: TcpBanner,
            services: WindowsServices,
        }
    }

    fn mercury_context(&self, root: &Path) -> Result<crate::component_power::Context<'_>> {
        crate::component_power::live_context(
            "mercury",
            root,
            &root.join("MercuryMail"),
            &self.services,
        )
    }
}

impl Env for LiveEnv {
    fn processes(&self) -> &dyn ProcessControl {
        &self.processes
    }

    fn tasks(&self) -> &dyn TaskScheduler {
        &self.tasks
    }

    fn probe(&self) -> &dyn BannerProbe {
        &self.probe
    }

    fn info(&self, http_port: u16) -> Option<Info> {
        probe::http_info(http_port)
    }

    fn send_test_mail(&self, smtp_port: u16, subject: &str) -> Result<()> {
        probe::smtp_send(
            std::net::SocketAddr::from(([127, 0, 0, 1], smtp_port)),
            subject,
        )
    }

    fn php_mail_test(&self, root: &Path, smtp_port: u16, subject: &str) -> Result<()> {
        let php_dir = root.join("php");
        let php = php_dir.join("php.exe");
        let ini = php_dir.join("php.ini");
        if !php.is_file() || !ini.is_file() {
            return Err(MigrateError::GateBlocked(format!(
                "there's no php.exe and php.ini in {}, so mail couldn't be sent through PHP",
                php_dir.display()
            )));
        }
        let script = std::env::temp_dir().join(format!(
            "xampp-toolbox-mail-{:016x}.php",
            rand::random::<u64>()
        ));
        std::fs::write(
            &script,
            "<?php exit(mail('test@localhost', $argv[1], 'Sent through PHP by XAMPP Toolbox.', \
             'From: xampp-toolbox@localhost') ? 0 : 1);\n",
        )?;
        let mut cmd = crate::platform::command(&php);
        cmd.current_dir(&php_dir).arg("-c").arg(&ini);
        // The live php.ini decides, unless a test port was chosen.
        if smtp_port != super::layout::DEFAULT_SMTP_PORT {
            cmd.arg("-d").arg(format!("smtp_port={smtp_port}"));
        }
        cmd.arg("-f").arg(&script).arg(subject);
        let out = crate::platform::output_with_timeout(&mut cmd, crate::platform::SHORT_TIMEOUT);
        let _ = std::fs::remove_file(&script);
        let out = out.map_err(|e| MigrateError::Other(format!("couldn't run php.exe ({e})")))?;
        if out.status.success() {
            Ok(())
        } else {
            let text = format!(
                "{} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            Err(MigrateError::GateBlocked(format!(
                "PHP's mail() didn't reach Mailpit: {}",
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            )))
        }
    }

    fn start_owned(
        &self,
        exe: &Path,
        args: &[String],
        cwd: &Path,
    ) -> Result<Box<dyn OwnedMailpit>> {
        let child = crate::platform::command(exe)
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                MigrateError::GateBlocked(format!("couldn't start {}: {e}", exe.display()))
            })?;
        let mut owned = LiveOwned { child };
        // Tied to this app, so a crash can't leave it holding a port.
        if let Err(e) = crate::owned_process::end_with_this_process(&owned.child) {
            let _ = owned.child.kill();
            let _ = owned.child.wait();
            return Err(MigrateError::GateBlocked(format!(
                "the test copy of Mailpit couldn't be tied to this app, so it wasn't run: {e}"
            )));
        }
        Ok(Box::new(owned))
    }

    fn free_ports(&self) -> Result<(u16, u16)> {
        probe::free_loopback_ports()
    }

    fn mercury_check(&self, root: &Path, work: &Path) -> Result<Option<ComponentCheck>> {
        if !root.join("MercuryMail").is_dir() {
            return Ok(None);
        }
        let ctx = self.mercury_context(root)?;
        crate::component_power::check_with(root, work, "mercury", &ctx)
    }

    fn mercury_off(&self, root: &Path, work: &Path) -> Result<PowerReport> {
        let ctx = self.mercury_context(root)?;
        crate::component_power::turn_off_with(root, work, "mercury", &ctx)
    }

    fn mercury_on(&self, root: &Path, work: &Path) -> Result<PowerReport> {
        let ctx = self.mercury_context(root)?;
        crate::component_power::turn_on_with(root, work, "mercury", &ctx)
    }

    fn grant_local_service(&self, dir: &Path) -> Result<()> {
        let out = crate::platform::output_with_timeout(
            crate::platform::command("icacls.exe")
                .arg(dir)
                .arg("/grant")
                .arg(format!("*{}:(OI)(CI)M", super::task::LOCAL_SERVICE_SID)),
            crate::platform::SHORT_TIMEOUT,
        )
        .map_err(|e| MigrateError::Other(format!("couldn't run icacls.exe ({e})")))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(MigrateError::GateBlocked(format!(
                "couldn't let Local Service use {} ({})",
                dir.display(),
                String::from_utf8_lossy(&out.stdout)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            )))
        }
    }

    fn require_elevated(&self, action: &str) -> Result<()> {
        crate::elevation::require_elevated(action)
    }

    fn claim_install(&self, root: &Path, work: &Path) -> Result<()> {
        crate::install_registry::claim(root, work, crate::install_registry::Scope::Upgrade)
    }

    fn pause(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

struct LiveOwned {
    child: std::process::Child,
}

impl OwnedMailpit for LiveOwned {
    fn exited(&mut self) -> Option<String> {
        self.child.try_wait().ok().flatten().map(|s| s.to_string())
    }

    fn stop(&mut self) -> Result<()> {
        if self.exited().is_none() {
            self.child.kill()?;
        }
        self.child.wait()?;
        Ok(())
    }
}

impl Drop for LiveOwned {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// A fake machine for tests: a process table, a task list, a Mercury service,
/// and a Mailpit that "serves" whenever a `mailpit.exe` is in the process
/// table.
#[cfg(test)]
pub mod fake {
    use super::*;
    use crate::component_power::Context;
    use crate::component_service::fake::FakeServices;
    use crate::component_service::StartType;
    use crate::discover::ServiceInfo;
    use crate::filezilla_update::verify::{PortHolder, PortProgram};
    use crate::module_process::fake::FakeProcesses;
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;

    pub struct FakeEnv {
        pub procs: std::rc::Rc<FakeProcesses>,
        pub tasks: super::super::task::fake::FakeTasks,
        pub mercury: FakeServices,
        pub mercury_exe: PathBuf,
        /// This install's `mailpit\mailpit.exe`: only a process with exactly
        /// this path is "the" Mailpit.
        pub mailpit_exe: PathBuf,
        /// After this checkpoint, Mailpit stops answering.
        pub silence_after: RefCell<Option<String>>,
        /// After this checkpoint, Mailpit reports this version.
        pub version_after: RefCell<Option<(String, String)>>,
        /// Mercury is running from the Control Panel.
        pub control_panel: Cell<bool>,
        /// What the running Mailpit reports as its version.
        pub version: RefCell<String>,
        pub messages: Cell<u64>,
        /// Some other program listens on these ports.
        pub others: RefCell<HashMap<u16, (u32, PathBuf)>>,
        /// Fails these operations: `send_test_mail`, `php_mail`, `mercury_on`,
        /// `mercury_off`, `grant`, `free_ports`.
        pub fail: RefCell<HashSet<&'static str>>,
        /// A checkpoint that fails.
        pub fail_at: RefCell<Option<String>>,
        /// Mailpit doesn't answer after it starts.
        pub never_answers: Cell<bool>,
        pub elevated: Cell<bool>,
        pub elevation_asked: RefCell<Vec<String>>,
        pub calls: RefCell<Vec<String>>,
        pub php_mails: Cell<u32>,
        /// A test copy started through `start_owned` is running, with what
        /// it was started with.
        owned: std::rc::Rc<Cell<bool>>,
        owned_args: RefCell<String>,
        owned_messages: Cell<u64>,
    }

    impl FakeEnv {
        /// `root` has a Mercury service (running) when `mercury` is true.
        pub fn new(root: &Path, mercury: bool, mercury_running: bool) -> Self {
            let mercury_exe = root.join("MercuryMail").join("mercury.exe");
            let services = FakeServices::default();
            if mercury {
                services.add(
                    "Mercury",
                    StartType::Automatic,
                    mercury_running,
                    &format!("\"{}\" -s", mercury_exe.display()),
                );
            }
            let procs = std::rc::Rc::new(FakeProcesses::default());
            let tasks: super::super::task::fake::FakeTasks = Default::default();
            // Running the task starts Mailpit with the install's arguments,
            // as the real task does.
            let (hook_procs, hook_exe, hook_root) = (
                procs.clone(),
                root.join("mailpit").join("mailpit.exe"),
                root.to_path_buf(),
            );
            *tasks.on_run.borrow_mut() = Some(Box::new(move || {
                use crate::module_process::ProcessControl;
                if hook_procs.count(&hook_exe) == 0 {
                    let args = super::super::layout::install_args(
                        &hook_root,
                        super::super::layout::Ports::default(),
                    );
                    let _ = hook_procs.start_detached(&hook_exe, &args, &hook_root);
                }
            }));
            Self {
                procs,
                tasks,
                mercury: services,
                mercury_exe,
                mailpit_exe: root.join("mailpit").join("mailpit.exe"),
                silence_after: RefCell::new(None),
                version_after: RefCell::new(None),
                control_panel: Cell::new(false),
                version: RefCell::new("1.34.0".into()),
                messages: Cell::new(0),
                others: RefCell::new(HashMap::new()),
                fail: RefCell::new(HashSet::new()),
                fail_at: RefCell::new(None),
                never_answers: Cell::new(false),
                elevated: Cell::new(true),
                elevation_asked: RefCell::new(Vec::new()),
                calls: RefCell::new(Vec::new()),
                php_mails: Cell::new(0),
                owned: std::rc::Rc::new(Cell::new(false)),
                owned_args: RefCell::new(String::new()),
                owned_messages: Cell::new(0),
            }
        }

        pub fn fail_op(&self, op: &'static str) {
            self.fail.borrow_mut().insert(op);
        }

        fn failing(&self, op: &str) -> bool {
            self.fail.borrow().contains(op)
        }

        pub fn mercury_running(&self) -> bool {
            self.mercury
                .services
                .borrow()
                .get("Mercury")
                .is_some_and(|s| s.running)
        }

        /// (smtp, http, is a test copy) of the Mailpit that is serving.
        fn serving(&self) -> Option<(u16, u16, bool)> {
            fn ports_in(line: &str) -> Option<(u16, u16)> {
                let port_after = |flag: &str| -> Option<u16> {
                    let at = line.find(flag)? + flag.len();
                    line[at..]
                        .split_whitespace()
                        .next()?
                        .rsplit(':')
                        .next()?
                        .parse()
                        .ok()
                };
                Some((port_after("--smtp")?, port_after("--listen")?))
            }
            if self.never_answers.get() {
                return None;
            }
            if self.owned.get() {
                let (a, b) = ports_in(&self.owned_args.borrow())?;
                return Some((a, b, true));
            }
            if self.procs.count(&self.mailpit_exe) == 0 {
                return None;
            }
            let calls = self.procs.calls.borrow();
            let last = calls.iter().rev().find(|c| c.starts_with("start "))?;
            let (a, b) = ports_in(last)?;
            Some((a, b, false))
        }

        fn running_ports(&self) -> Option<(u16, u16)> {
            self.serving().map(|(a, b, _)| (a, b))
        }

        fn mailpit_pid(&self) -> u32 {
            let want = crate::module_process::identity_key(&self.mailpit_exe);
            self.procs
                .running
                .borrow()
                .iter()
                .find(|(_, p)| crate::module_process::identity_key(p) == want)
                .map_or(0, |(pid, _)| *pid)
        }

        fn context<'a>(&'a self, root: &Path) -> Context<'a> {
            let registered = self
                .mercury
                .services
                .borrow()
                .iter()
                .map(|(name, s)| ServiceInfo {
                    name: name.clone(),
                    state: String::new(),
                    image_path: s.image_path.clone(),
                })
                .collect();
            let processes = if self.control_panel.get() {
                vec![(
                    77,
                    root.join("MercuryMail")
                        .join("mercury-cp.exe")
                        .display()
                        .to_string(),
                )]
            } else {
                Vec::new()
            };
            Context {
                services: &self.mercury,
                registered,
                processes,
                tomcat_port: None,
                ini_path: root.join("xampp-control.ini"),
            }
        }
    }

    impl BannerProbe for FakeEnv {
        fn banner(&self, port: u16) -> Option<String> {
            if let Some((smtp, _)) = self.running_ports() {
                if port == smtp {
                    return Some("220 fake Mailpit ESMTP Service ready".into());
                }
            }
            if port == 25 && self.mercury_running() {
                return Some("220 fake ESMTP server ready".into());
            }
            self.others.borrow().get(&port).map(|_| "220 other".into())
        }

        fn holder(&self, port: u16) -> PortHolder {
            if let Some((smtp, http)) = self.running_ports() {
                if port == smtp || port == http {
                    let pid = self.mailpit_pid();
                    let exe = self
                        .procs
                        .running
                        .borrow()
                        .iter()
                        .find(|(p, _)| *p == pid)
                        .map(|(_, e)| e.display().to_string());
                    return PortHolder::Programs(vec![PortProgram { pid, exe }]);
                }
            }
            if port == 25 && self.mercury_running() {
                return PortHolder::Programs(vec![PortProgram {
                    pid: 999,
                    exe: Some(self.mercury_exe.display().to_string()),
                }]);
            }
            match self.others.borrow().get(&port) {
                Some((pid, exe)) => PortHolder::Programs(vec![PortProgram {
                    pid: *pid,
                    exe: Some(exe.display().to_string()),
                }]),
                None => PortHolder::Nobody,
            }
        }
    }

    struct FakeOwned {
        running: std::rc::Rc<Cell<bool>>,
    }

    impl OwnedMailpit for FakeOwned {
        fn exited(&mut self) -> Option<String> {
            (!self.running.get()).then(|| "stopped".to_owned())
        }
        fn stop(&mut self) -> Result<()> {
            self.running.set(false);
            Ok(())
        }
    }

    impl Env for FakeEnv {
        fn processes(&self) -> &dyn ProcessControl {
            &*self.procs
        }

        fn tasks(&self) -> &dyn TaskScheduler {
            &self.tasks
        }

        fn probe(&self) -> &dyn BannerProbe {
            self
        }

        fn info(&self, http_port: u16) -> Option<Info> {
            let (_, http, owned) = self.serving()?;
            let messages = if owned {
                self.owned_messages.get()
            } else {
                self.messages.get()
            };
            (http == http_port).then(|| Info {
                version: self.version.borrow().clone(),
                messages,
                unread: messages,
                database_size: 0,
            })
        }

        fn send_test_mail(&self, smtp_port: u16, _subject: &str) -> Result<()> {
            self.calls.borrow_mut().push("send_test_mail".into());
            if (self.failing("send_test_mail") && !self.owned.get())
                || (self.failing("send_test_mail_owned") && self.owned.get())
            {
                return Err(MigrateError::Other(
                    "the SMTP server refused the message".into(),
                ));
            }
            match self.serving() {
                Some((smtp, _, owned)) if smtp == smtp_port => {
                    let counter = if owned {
                        &self.owned_messages
                    } else {
                        &self.messages
                    };
                    counter.set(counter.get() + 1);
                    Ok(())
                }
                _ => Err(MigrateError::Other(format!(
                    "couldn't connect to 127.0.0.1:{smtp_port}"
                ))),
            }
        }

        fn php_mail_test(&self, _root: &Path, smtp_port: u16, subject: &str) -> Result<()> {
            self.calls.borrow_mut().push("php_mail".into());
            if self.failing("php_mail") {
                return Err(MigrateError::GateBlocked(
                    "PHP's mail() didn't reach Mailpit".into(),
                ));
            }
            self.php_mails.set(self.php_mails.get() + 1);
            self.send_test_mail(smtp_port, subject)
        }

        fn start_owned(
            &self,
            exe: &Path,
            args: &[String],
            _cwd: &Path,
        ) -> Result<Box<dyn OwnedMailpit>> {
            self.calls.borrow_mut().push(format!(
                "start_owned {} {}",
                exe.display(),
                args.join(" ")
            ));
            *self.owned_args.borrow_mut() = args.join(" ");
            self.owned_messages.set(0);
            self.owned.set(true);
            Ok(Box::new(FakeOwned {
                running: self.owned.clone(),
            }))
        }

        fn free_ports(&self) -> Result<(u16, u16)> {
            if self.failing("free_ports") {
                return Err(MigrateError::Other("no free port".into()));
            }
            Ok((41025, 48025))
        }

        fn mercury_check(&self, root: &Path, work: &Path) -> Result<Option<ComponentCheck>> {
            crate::component_power::check_with(root, work, "mercury", &self.context(root))
        }

        fn mercury_off(&self, root: &Path, work: &Path) -> Result<PowerReport> {
            self.calls.borrow_mut().push("mercury_off".into());
            if self.failing("mercury_off") {
                return Err(MigrateError::GateBlocked(
                    "Mercury wouldn't turn off".into(),
                ));
            }
            crate::component_power::turn_off_with(root, work, "mercury", &self.context(root))
        }

        fn mercury_on(&self, root: &Path, work: &Path) -> Result<PowerReport> {
            self.calls.borrow_mut().push("mercury_on".into());
            if self.failing("mercury_on") {
                return Err(MigrateError::GateBlocked("Mercury wouldn't turn on".into()));
            }
            crate::component_power::turn_on_with(root, work, "mercury", &self.context(root))
        }

        fn grant_local_service(&self, dir: &Path) -> Result<()> {
            self.calls
                .borrow_mut()
                .push(format!("grant {}", dir.display()));
            if self.failing("grant") {
                return Err(MigrateError::GateBlocked("access is denied".into()));
            }
            Ok(())
        }

        fn require_elevated(&self, action: &str) -> Result<()> {
            self.elevation_asked.borrow_mut().push(action.to_owned());
            if self.elevated.get() {
                Ok(())
            } else {
                Err(MigrateError::GateBlocked(format!(
                    "{action} needs administrator rights"
                )))
            }
        }

        fn claim_install(&self, _root: &Path, _work: &Path) -> Result<()> {
            Ok(())
        }

        fn checkpoint(&self, name: &str) -> Result<()> {
            if self.silence_after.borrow().as_deref() == Some(name) {
                self.never_answers.set(true);
            }
            if let Some((at, version)) = self.version_after.borrow().as_ref() {
                if at == name {
                    *self.version.borrow_mut() = version.clone();
                }
            }
            if self.fail_at.borrow().as_deref() == Some(name) {
                return Err(MigrateError::Other(format!("simulated failure at {name}")));
            }
            Ok(())
        }

        fn pause(&self, _d: Duration) {}
    }
}
