//! Everything the Tomcat switch needs from the machine, behind one trait so
//! the switch is tested against a fake and never touches a real Windows
//! service, the registry, a port or a Java program. [`LiveEnv`] is the real
//! one; the real implementations are exercised on a Windows VM, not in unit
//! tests.
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use super::inventory::{self, TomcatCheck};
use super::test_instance::bootstrap_command;
use crate::component_service::{ProcrunParams, ServiceManager, WindowsProcrun, WindowsServices};
use crate::error::{MigrateError, Result};

/// What a GET came back with.
#[derive(Debug, Clone, Default)]
pub struct HttpAnswer {
    pub status: Option<u16>,
    /// A 2xx/3xx whose body is a Tomcat error page.
    pub tomcat_error: bool,
    pub error: Option<String>,
}

/// A Tomcat the app started itself, to check the new build answers.
pub struct OwnedStart {
    pub java: PathBuf,
    pub java_feature: Option<u32>,
    /// `CATALINA_HOME` and `CATALINA_BASE`: the install's `tomcat` folder.
    pub home: PathBuf,
}

pub trait OwnedTomcat {
    /// Why the program has already ended, if it has.
    fn exited(&mut self) -> Option<String>;
    /// Sends `command` to the shutdown port (when there is one) and waits
    /// `grace` for the program to end; ends it by force after that.
    fn shutdown(&mut self, port: Option<u16>, command: &str, grace: Duration) -> Result<()>;
}

pub trait Env {
    fn services(&self) -> &dyn ServiceManager;
    fn procrun(&self) -> &dyn ProcrunParams;
    /// The names of the Windows services whose program is inside `folder`.
    fn services_from(&self, folder: &Path) -> Result<Vec<String>>;
    /// Why Tomcat counts as running from the XAMPP Control Panel; `None` when
    /// it doesn't.
    fn control_panel_tomcat(&self, root: &Path) -> Result<Option<String>>;
    fn port_answers(&self, port: u16) -> bool;
    fn http_get(&self, url: &str) -> HttpAnswer;
    /// The update check: Java, which versions can still be chosen.
    fn check(&self, root: &Path, work: &Path) -> TomcatCheck;
    /// The Java feature version a service runs on, if it can be told.
    fn service_java_feature(&self, service: &str) -> Option<u32>;
    fn start_owned(&self, start: &OwnedStart) -> Result<Box<dyn OwnedTomcat>>;
    fn require_elevated(&self, action: &str) -> Result<()>;
    /// Records that this work folder is the one updating this install.
    fn claim_install(&self, root: &Path, work: &Path) -> Result<()>;
    fn pause(&self, d: Duration);
}

pub struct LiveEnv {
    services: WindowsServices,
    procrun: WindowsProcrun,
}

impl LiveEnv {
    pub fn new() -> Self {
        Self {
            services: WindowsServices,
            procrun: WindowsProcrun,
        }
    }
}

impl Default for LiveEnv {
    fn default() -> Self {
        Self::new()
    }
}

impl Env for LiveEnv {
    fn services(&self) -> &dyn ServiceManager {
        &self.services
    }

    fn procrun(&self) -> &dyn ProcrunParams {
        &self.procrun
    }

    fn services_from(&self, folder: &Path) -> Result<Vec<String>> {
        let all = crate::discover::list_services_via_sc().map_err(|e| {
            MigrateError::GateBlocked(format!("couldn't list Windows services ({e})"))
        })?;
        Ok(all
            .into_iter()
            .filter(|s| crate::services::service_runs_from(s, folder))
            .map(|s| s.name)
            .collect())
    }

    fn control_panel_tomcat(&self, root: &Path) -> Result<Option<String>> {
        let folder = root.join("tomcat");
        let ctx = crate::component_power::live_context("tomcat", root, &folder, &self.services)?;
        Ok(crate::component_power::tomcat_running_from_control_panel(
            &ctx,
        ))
    }

    fn port_answers(&self, port: u16) -> bool {
        crate::extra_components::port_answers(port)
    }

    fn http_get(&self, url: &str) -> HttpAnswer {
        use std::io::Read;
        let client = match crate::local_http::client_builder()
            .timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .build()
        {
            Ok(c) => c,
            Err(e) => {
                return HttpAnswer {
                    error: Some(e.to_string()),
                    ..HttpAnswer::default()
                }
            }
        };
        match client.get(url).send() {
            Ok(response) => {
                let status = response.status().as_u16();
                let mut body = Vec::new();
                let _ = response.take(64 * 1024).read_to_end(&mut body);
                let text = String::from_utf8_lossy(&body);
                HttpAnswer {
                    status: Some(status),
                    tomcat_error: (200..400).contains(&status)
                        && super::watch::looks_like_tomcat_error(&text),
                    error: None,
                }
            }
            Err(e) => HttpAnswer {
                error: Some(e.to_string()),
                ..HttpAnswer::default()
            },
        }
    }

    fn check(&self, root: &Path, work: &Path) -> TomcatCheck {
        inventory::check(root, work)
    }

    fn service_java_feature(&self, service: &str) -> Option<u32> {
        super::java::service_java(
            &super::java::WindowsRegistry,
            service,
            &super::java::read_home_live,
        )
        .java
        .and_then(|j| j.feature)
    }

    fn start_owned(&self, start: &OwnedStart) -> Result<Box<dyn OwnedTomcat>> {
        let logs = start.home.join("logs");
        std::fs::create_dir_all(&logs)?;
        std::fs::create_dir_all(start.home.join("temp"))?;
        let console = std::fs::File::create(logs.join("xampp-toolbox-verify-console.txt"))?;
        let console_err = console.try_clone()?;
        let mut cmd = bootstrap_command(
            &start.java,
            start.java_feature,
            &start.home,
            &start.home,
            "start",
        );
        cmd.stdin(Stdio::null())
            .stdout(Stdio::from(console))
            .stderr(Stdio::from(console_err));
        let child = cmd.spawn().map_err(|e| {
            MigrateError::GateBlocked(format!("couldn't start {}: {e}", start.java.display()))
        })?;
        let mut owned = LiveOwned { child };
        // Tied to this app so it can't outlive it holding Tomcat's ports.
        if let Err(e) = crate::owned_process::end_with_this_process(&owned.child) {
            let _ = owned.child.kill();
            let _ = owned.child.wait();
            return Err(MigrateError::GateBlocked(format!(
                "the verification copy of Tomcat couldn't be tied to this app, so it wasn't run: {e}"
            )));
        }
        Ok(Box::new(owned))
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

impl OwnedTomcat for LiveOwned {
    fn exited(&mut self) -> Option<String> {
        self.child.try_wait().ok().flatten().map(|s| s.to_string())
    }

    fn shutdown(&mut self, port: Option<u16>, command: &str, grace: Duration) -> Result<()> {
        use std::io::Write;
        let grace = if port.is_some() {
            grace
        } else {
            Duration::ZERO
        };
        if let (None, Some(port)) = (self.exited(), port) {
            if let Ok(mut stream) = std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                Duration::from_secs(2),
            ) {
                let _ = stream.write_all(command.as_bytes());
            }
        }
        let deadline = std::time::Instant::now() + grace;
        while std::time::Instant::now() < deadline {
            if self.exited().is_some() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if self.exited().is_none() {
            self.child.kill()?;
            self.child.wait()?;
        }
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
