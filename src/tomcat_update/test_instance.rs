//! The Tomcat test instance (B3, docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §5.5).
//!
//! The prepared Tomcat is started in a separate `CATALINA_BASE` under the
//! work folder, on free loopback ports, with `java.exe` run directly (no
//! `.bat`). The base holds a copy of the prepared `conf\` (its `server.xml`
//! rewritten: shutdown port and HTTP port replaced, AJP and HTTPS connectors
//! removed) and a copy of the new build's stock `webapps\ROOT`. The user's
//! own web apps are left out unless the person asked for them, because they
//! may connect to the user's databases. The process is tied to this app with
//! a job object, so it can't outlive it, and is killed when the test ends.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::prepare::{parse_log, OwnApp};
use super::server_xml::{self, TestPorts};
use crate::error::{MigrateError, Result};

/// Ports the usual Tomcat setups use; a test never takes one even if free.
const AVOID_PORTS: [u16; 6] = [8005, 8080, 8009, 8443, 8081, 8180];
const START_TIMEOUT: Duration = Duration::from_secs(120);
const DEPLOY_TIMEOUT: Duration = Duration::from_secs(60);

/// What the test needs to know.
pub struct TestContext<'a> {
    pub java: &'a Path,
    pub java_feature: Option<u32>,
    pub version: &'a str,
    /// The prepared Tomcat (`CATALINA_HOME`).
    pub home: &'a Path,
    /// The new build's own `webapps\ROOT`.
    pub stock_root: &'a Path,
    /// The test `CATALINA_BASE`.
    pub base: PathBuf,
    /// Where the test's logs are copied before the base is removed.
    pub logs_keep: PathBuf,
    pub deploy_own_apps: bool,
    pub own_apps: &'a [OwnApp],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppTest {
    pub name: String,
    pub context: String,
    pub destination: String,
    pub deployed: bool,
    pub status: Option<u16>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TestOutcome {
    /// An instance was started.
    pub started: bool,
    pub http_port: Option<u16>,
    pub shutdown_port: Option<u16>,
    /// The status of `GET /`.
    pub root_status: Option<u16>,
    pub severe: Vec<String>,
    pub warnings: Vec<String>,
    pub apps: Vec<AppTest>,
    /// What the test copy of `server.xml` changed, and other facts.
    pub notes: Vec<String>,
    pub blockers: Vec<String>,
    pub log_tail: Vec<String>,
    pub logs_saved_to: Option<PathBuf>,
}

impl TestOutcome {
    pub fn ok(&self) -> bool {
        self.blockers.is_empty() && self.started
    }
}

/// `n` distinct loopback ports that `is_free` accepts, none of them a port
/// the usual Tomcat setups use, starting from a random place so a port a
/// moment ago in use isn't picked again at once.
pub fn pick_free_ports(n: usize, is_free: &dyn Fn(u16) -> bool, seed: u16) -> Vec<u16> {
    let mut out = Vec::new();
    let span = 30_000u32;
    for i in 0..span {
        let p = (20_000 + (seed as u32 + i) % span) as u16;
        if AVOID_PORTS.contains(&p) || out.contains(&p) || !is_free(p) {
            continue;
        }
        out.push(p);
        if out.len() == n {
            break;
        }
    }
    out
}

/// The URL path an app answers on: `ROOT` is `/`, `a#b` is `/a/b`.
pub fn context_path(name: &str) -> String {
    if name.eq_ignore_ascii_case("ROOT") {
        return "/".to_owned();
    }
    let base = name.split("##").next().unwrap_or(name);
    format!("/{}/", base.replace('#', "/"))
}

fn java_options(feature: Option<u32>) -> Vec<String> {
    let mut v = vec![
        "-Djava.protocol.handler.pkgs=org.apache.catalina.webresources".to_owned(),
        "-Djdk.tls.ephemeralDHKeySize=2048".to_owned(),
    ];
    // What catalina.bat adds on Java 9 and newer.
    if feature.is_some_and(|f| f >= 9) {
        for opens in [
            "java.base/java.lang",
            "java.base/java.io",
            "java.base/java.util",
            "java.base/java.util.concurrent",
            "java.rmi/sun.rmi.transport",
        ] {
            v.push(format!("--add-opens={opens}=ALL-UNNAMED"));
        }
    }
    v
}

/// `java.exe` running Tomcat's `Bootstrap` for `action` (`configtest` or
/// `start`), the way `catalina.bat` would, with `home` as `CATALINA_HOME`
/// and `base` as `CATALINA_BASE`.
pub fn bootstrap_command(
    java: &Path,
    feature: Option<u32>,
    home: &Path,
    base: &Path,
    action: &str,
) -> std::process::Command {
    let bin = home.join("bin");
    let mut cmd = crate::platform::command(java);
    cmd.args(java_options(feature))
        .arg("-cp")
        .arg(format!(
            "{};{}",
            bin.join("bootstrap.jar").display(),
            bin.join("tomcat-juli.jar").display()
        ))
        .arg(format!("-Dcatalina.home={}", home.display()))
        .arg(format!("-Dcatalina.base={}", base.display()))
        .arg(format!("-Djava.io.tmpdir={}", base.join("temp").display()))
        .arg(format!(
            "-Djava.util.logging.config.file={}",
            base.join("conf").join("logging.properties").display()
        ))
        .arg("-Djava.util.logging.manager=org.apache.juli.ClassLoaderLogManager")
        .arg("org.apache.catalina.startup.Bootstrap")
        .arg(action)
        .env("CATALINA_HOME", home)
        .env("CATALINA_BASE", base)
        .current_dir(base);
    cmd
}

/// Builds the test base: top-level configuration files, the stock ROOT, empty `logs`,
/// `temp` and `work`, and, when asked for, the own apps. Returns what the
/// `server.xml` rewrite did.
pub fn build_base(ctx: &TestContext, ports: &TestPorts) -> Result<server_xml::TestRewrite> {
    if ctx.base.exists() {
        std::fs::remove_dir_all(&ctx.base)?;
    }
    for d in ["logs", "temp", "work", "webapps"] {
        std::fs::create_dir_all(ctx.base.join(d))?;
    }
    let conf_from = ctx.home.join("conf");
    let conf_to = ctx.base.join("conf");
    std::fs::create_dir_all(&conf_to)?;
    for entry in std::fs::read_dir(&conf_from)? {
        crate::jobs::check_cancelled()?;
        let entry = entry?;
        let name = entry.file_name();
        // Engine/host context descriptors and the default context may point
        // to live deployments; the test uses only the explicit app copies.
        if entry.file_type()?.is_dir() || name.to_string_lossy().eq_ignore_ascii_case("context.xml")
        {
            continue;
        }
        crate::php_update::prepare::copy_tree(&entry.path(), &conf_to.join(&name))?;
    }
    let server = conf_to.join("server.xml");
    let text = std::fs::read_to_string(&server)
        .map_err(|e| MigrateError::Other(format!("couldn't read {}: {e}", server.display())))?;
    let rewrite = server_xml::rewrite_for_test(&text, ports);
    std::fs::write(&server, &rewrite.text)?;

    crate::php_update::prepare::copy_tree(ctx.stock_root, &ctx.base.join("webapps").join("ROOT"))?;
    if ctx.deploy_own_apps {
        for app in ctx.own_apps {
            for entry in &app.entries {
                let from = ctx.home.join(&app.destination).join(entry);
                let to_dir = ctx.base.join(&app.destination);
                std::fs::create_dir_all(&to_dir)?;
                crate::php_update::prepare::copy_tree(&from, &to_dir.join(entry))?;
            }
        }
    }
    Ok(rewrite)
}

/// SEVERE and WARNING lines of the logs under `logs`, and the last lines of
/// `catalina.*.log`.
pub fn scan_logs(logs: &Path) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut severe = Vec::new();
    let mut warnings = Vec::new();
    let mut tail = Vec::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(logs)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    let n = p
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase();
                    (n.ends_with(".log") || n == "console.txt") && !n.contains("access")
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    for f in files {
        let Ok(bytes) = std::fs::read(&f) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let (s, w) = parse_log(&text);
        severe.extend(s);
        warnings.extend(w);
        if f.file_name()
            .is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("catalina."))
        {
            let lines: Vec<&str> = text.lines().collect();
            tail = lines
                .iter()
                .skip(lines.len().saturating_sub(40))
                .map(|l| (*l).to_owned())
                .collect();
        }
    }
    // The same line is in the log file and on the console.
    let mut seen = std::collections::HashSet::new();
    severe.retain(|l| seen.insert(l.clone()));
    warnings.retain(|l| seen.insert(l.clone()));
    (severe, warnings, tail)
}

/// Kills the child when dropped, whichever way the test ends.
struct Guard(std::process::Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn accepts(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(300),
    )
    .is_ok()
}

fn get_status(port: u16, path: &str) -> std::result::Result<u16, String> {
    let client = crate::local_http::client_builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    client
        .get(format!("http://127.0.0.1:{port}{path}"))
        .send()
        .map(|r| r.status().as_u16())
        .map_err(|e| e.to_string())
}

fn get_status_retrying(port: u16, path: &str, tries: u32) -> std::result::Result<u16, String> {
    let mut last = String::new();
    for _ in 0..tries {
        crate::jobs::check_cancelled().map_err(|e| e.to_string())?;
        match get_status(port, path) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(last)
}

/// Runs the test on this computer: starts Tomcat, checks it answers, scans the
/// logs, stops it and removes the base. A failure to even start is in the
/// outcome's `blockers`; only cancellation is an `Err`.
pub fn run_live(ctx: &TestContext, is_free: &dyn Fn(u16) -> bool) -> Result<TestOutcome> {
    let mut out = TestOutcome::default();
    let picked = pick_free_ports(2, is_free, rand::random::<u16>());
    let [shutdown, http] = picked[..] else {
        out.blockers
            .push("No free port was found for the test copy of Tomcat.".to_owned());
        return Ok(out);
    };
    out.shutdown_port = Some(shutdown);
    out.http_port = Some(http);
    let rewrite = match build_base(ctx, &TestPorts { shutdown, http }) {
        Ok(r) => r,
        Err(MigrateError::Cancelled) => return Err(MigrateError::Cancelled),
        Err(e) => {
            out.blockers
                .push(format!("The test copy of Tomcat couldn't be set up: {e}"));
            let _ = std::fs::remove_dir_all(&ctx.base);
            return Ok(out);
        }
    };
    out.notes.push(format!(
        "Test copy of server.xml: shutdown port {shutdown}, HTTP port {http} (loopback only); removed {} and {}{}{}.",
        crate::plural(rewrite.removed_ajp as usize, "AJP connector"),
        crate::plural(rewrite.removed_https as usize, "HTTPS connector"),
        if rewrite.removed_extra_http > 0 {
            format!(", {}", crate::plural(rewrite.removed_extra_http as usize, "further HTTP connector"))
        } else {
            String::new()
        },
        if rewrite.removed_contexts > 0 {
            format!(", {}", crate::plural(rewrite.removed_contexts as usize, "<Context> element"))
        } else {
            String::new()
        },
    ));
    if rewrite.http_connectors == 0 {
        out.blockers.push(
            "server.xml has no plain HTTP connector, so the test copy couldn't be asked for a page."
                .to_owned(),
        );
        let _ = std::fs::remove_dir_all(&ctx.base);
        return Ok(out);
    }

    let console = std::fs::File::create(ctx.base.join("logs").join("console.txt"))?;
    let console_err = console.try_clone()?;
    let mut cmd = bootstrap_command(ctx.java, ctx.java_feature, ctx.home, &ctx.base, "start");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(console))
        .stderr(Stdio::from(console_err));
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            out.blockers
                .push(format!("Couldn't start {}: {e}", ctx.java.display()));
            let _ = std::fs::remove_dir_all(&ctx.base);
            return Ok(out);
        }
    };
    let mut guard = Guard(child);
    if let Err(e) = crate::owned_process::end_with_this_process(&guard.0) {
        out.blockers.push(format!(
            "The test copy of Tomcat couldn't be tied to this app, so it wasn't run: {e}"
        ));
        drop(guard);
        let _ = std::fs::remove_dir_all(&ctx.base);
        return Ok(out);
    }
    out.started = true;

    let deadline = Instant::now() + START_TIMEOUT;
    let mut up = false;
    let mut early_exit = None;
    while Instant::now() < deadline {
        crate::jobs::check_cancelled()?; // Guard's drop ends the process
        if let Ok(Some(status)) = guard.0.try_wait() {
            early_exit = Some(status.to_string());
            break;
        }
        if accepts(http) {
            up = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if !up {
        out.blockers.push(match early_exit {
            Some(s) => {
                format!("The test copy of Tomcat stopped by itself ({s}) before it answered.")
            }
            None => format!(
                "The test copy of Tomcat didn't answer on 127.0.0.1:{http} within {} seconds.",
                START_TIMEOUT.as_secs()
            ),
        });
    } else {
        match get_status_retrying(http, "/", 10) {
            Ok(status) => {
                out.root_status = Some(status);
                if status != 200 {
                    out.blockers.push(format!(
                        "GET / on the test copy answered {status}, not 200."
                    ));
                }
            }
            Err(e) => out
                .blockers
                .push(format!("GET / on the test copy failed: {e}")),
        }
        if ctx.deploy_own_apps {
            check_own_apps(ctx, http, &mut out)?;
        }
    }
    // Stop it, then read what it logged.
    drop(guard);
    std::thread::sleep(Duration::from_millis(300));
    let logs = ctx.base.join("logs");
    let (severe, warnings, tail) = scan_logs(&logs);
    if !severe.is_empty() && out.started {
        out.blockers.push(format!(
            "The test copy of Tomcat logged {}; the first: {}",
            crate::plural(severe.len(), "SEVERE line"),
            crate::diagnostics::sanitize(&severe[0])
        ));
    }
    out.log_tail = if out.blockers.is_empty() {
        tail.into_iter()
            .map(|line| crate::diagnostics::sanitize(&line))
            .collect()
    } else {
        crate::failure_logs::tomcat_rehearsal(&logs)
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    };
    out.severe = severe
        .into_iter()
        .map(|line| crate::diagnostics::sanitize(&line))
        .collect();
    out.warnings = warnings
        .into_iter()
        .map(|line| crate::diagnostics::sanitize(&line))
        .collect();
    // Keep the logs, remove the base.
    if std::fs::create_dir_all(&ctx.logs_keep).is_ok() {
        let _ = std::fs::remove_dir_all(&ctx.logs_keep);
        if crate::php_update::prepare::copy_tree(&logs, &ctx.logs_keep).is_ok() {
            out.logs_saved_to = Some(ctx.logs_keep.clone());
        }
    }
    if let Err(e) = std::fs::remove_dir_all(&ctx.base) {
        out.notes.push(format!(
            "The test copy at {} couldn't be removed: {e}",
            ctx.base.display()
        ));
    }
    Ok(out)
}

fn check_own_apps(ctx: &TestContext, http: u16, out: &mut TestOutcome) -> Result<()> {
    let logs = ctx.base.join("logs");
    for app in ctx.own_apps {
        crate::jobs::check_cancelled()?;
        crate::jobs::report_progress(&format!("Waiting for {} to deploy", app.name));
        let needle = app.name.to_lowercase();
        let deadline = Instant::now() + DEPLOY_TIMEOUT;
        let mut deployed = false;
        loop {
            let all = full_catalina_text(&logs);
            deployed = deployed
                || all.lines().any(|l| {
                    let l = l.to_lowercase();
                    l.contains("deployment of web application")
                        && l.contains("has finished")
                        && l.contains(&needle)
                });
            if deployed || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let context = context_path(&app.name);
        let mut test = AppTest {
            name: app.name.clone(),
            context: context.clone(),
            destination: app.destination.clone(),
            deployed,
            status: None,
            detail: None,
        };
        if !deployed {
            out.blockers.push(format!(
                "{} didn't finish deploying in the test copy within {} seconds.",
                app.name,
                DEPLOY_TIMEOUT.as_secs()
            ));
        }
        match get_status_retrying(http, &context, 4) {
            Ok(s) => {
                test.status = Some(s);
                if s >= 500 {
                    out.blockers.push(format!(
                        "{} ({context}) answered {s} in the test copy.",
                        app.name
                    ));
                }
            }
            Err(e) => {
                test.detail = Some(e.clone());
                out.blockers.push(format!(
                    "{} ({context}) couldn't be fetched in the test copy: {e}",
                    app.name
                ));
            }
        }
        out.apps.push(test);
    }
    Ok(())
}

fn full_catalina_text(logs: &Path) -> String {
    let mut text = String::new();
    if let Ok(rd) = std::fs::read_dir(logs) {
        for e in rd.filter_map(|e| e.ok()) {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n.starts_with("catalina.") && n.ends_with(".log") {
                if let Ok(b) = std::fs::read(e.path()) {
                    text.push_str(&String::from_utf8_lossy(&b));
                    text.push('\n');
                }
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tomcat_update::server_xml::STOCK_9;

    fn temp(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("tomcat-ti-{tag}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn ports_are_distinct_free_and_avoid_the_usual_ones() {
        let busy = [20_000u16, 20_001];
        let ports = pick_free_ports(2, &|p| !busy.contains(&p), 0);
        assert_eq!(ports, vec![20_002, 20_003]);
        let all_but_a_few = pick_free_ports(
            3,
            &|p| p == 8080 || p == 25_000 || p == 25_001 || p == 25_002,
            0,
        );
        assert_eq!(all_but_a_few, vec![25_000, 25_001, 25_002]);
        assert!(pick_free_ports(1, &|_| false, 7).is_empty());
    }

    #[test]
    fn context_paths() {
        assert_eq!(context_path("ROOT"), "/");
        assert_eq!(context_path("blog"), "/blog/");
        assert_eq!(context_path("a#b"), "/a/b/");
        assert_eq!(context_path("app##2"), "/app/");
    }

    #[test]
    fn command_runs_bootstrap_directly_without_a_bat() {
        let cmd = bootstrap_command(
            Path::new(r"C:\Java\bin\java.exe"),
            Some(17),
            Path::new(r"D:\p\home"),
            Path::new(r"D:\p\base"),
            "configtest",
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args
            .iter()
            .any(|a| a == "org.apache.catalina.startup.Bootstrap"));
        assert_eq!(args.last().unwrap(), "configtest");
        assert!(args
            .iter()
            .any(|a| a == r"D:\p\home\bin\bootstrap.jar;D:\p\home\bin\tomcat-juli.jar"));
        assert!(args.iter().any(|a| a == r"-Dcatalina.base=D:\p\base"));
        assert!(args
            .iter()
            .any(|a| a.starts_with("--add-opens=java.base/java.lang")));
        assert!(!args.iter().any(|a| a.ends_with(".bat")));
        let java8 = bootstrap_command(
            Path::new("java"),
            Some(8),
            Path::new("h"),
            Path::new("b"),
            "start",
        );
        assert!(!java8
            .get_args()
            .any(|a| a.to_string_lossy().starts_with("--add-opens")));
    }

    #[test]
    fn base_has_conf_copy_rewritten_and_only_the_stock_root() {
        let work = temp("base");
        let home = work.join("home");
        std::fs::create_dir_all(home.join("conf").join("Catalina").join("localhost")).unwrap();
        let external = work.join("external-live");
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(external.join("ROOT.war"), b"live application").unwrap();
        let custom = STOCK_9
            .replace(
                "appBase=\"webapps\"",
                &format!(
                    "appBase=\"{}\" legacyAppBase=\"{}\" xmlBase=\"{}\"",
                    external.display(),
                    external.display(),
                    external.display()
                ),
            )
            .replace(
                "<Valve ",
                "<Context path=\"/external\" docBase=\"C:/live\"/><Valve ",
            );
        std::fs::write(home.join("conf").join("server.xml"), &custom).unwrap();
        std::fs::write(home.join("conf").join("web.xml"), "<web-app/>").unwrap();
        std::fs::write(
            home.join("conf")
                .join("Catalina")
                .join("localhost")
                .join("blog.xml"),
            "<Context docBase=\"C:/elsewhere/blog\"/>",
        )
        .unwrap();
        std::fs::create_dir_all(home.join("webapps").join("blog")).unwrap();
        std::fs::write(home.join("webapps").join("blog").join("index.jsp"), "mine").unwrap();
        let stock = work.join("stock-root");
        std::fs::create_dir_all(&stock).unwrap();
        std::fs::write(stock.join("index.jsp"), "stock").unwrap();
        let apps = vec![OwnApp {
            name: "blog".into(),
            entries: vec!["blog".into()],
            destination: "webapps".into(),
            note: None,
        }];
        let ctx = TestContext {
            java: Path::new("java"),
            java_feature: Some(8),
            version: "9.0.124",
            home: &home,
            stock_root: &stock,
            base: work.join("base"),
            logs_keep: work.join("keep"),
            deploy_own_apps: false,
            own_apps: &apps,
        };
        let ports = TestPorts {
            shutdown: 30001,
            http: 30002,
        };
        build_base(&ctx, &ports).unwrap();
        let server = std::fs::read_to_string(ctx.base.join("conf").join("server.xml")).unwrap();
        assert!(server.contains("port=\"30001\"") && server.contains("port=\"30002\""));
        assert!(server.contains("appBase=\"webapps\""));
        assert!(server.contains("legacyAppBase=\"webapps-javaee\""));
        assert!(server.contains("xmlBase=\"test-contexts-0\""));
        assert!(!server.contains(&external.display().to_string()));
        assert!(!server.contains("docBase"));
        assert!(!ctx.base.join("conf").join("Catalina").exists());
        assert_eq!(
            std::fs::read_to_string(ctx.base.join("webapps/ROOT/index.jsp")).unwrap(),
            "stock"
        );
        assert!(!ctx.base.join("webapps").join("blog").exists());
        // Production's prepared copy is unchanged.
        assert_eq!(
            std::fs::read_to_string(home.join("conf").join("server.xml")).unwrap(),
            custom
        );

        let ctx2 = TestContext {
            deploy_own_apps: true,
            ..ctx
        };
        build_base(&ctx2, &ports).unwrap();
        // Descriptors are not consulted: their docBase can point at production.
        let rewritten = std::fs::read_to_string(ctx2.base.join("conf/server.xml")).unwrap();
        assert!(rewritten.contains("xmlBase=\"test-contexts-0\""));
        assert!(!rewritten.contains(&external.display().to_string()));
        assert!(!rewritten.contains("docBase"));
        assert_eq!(
            std::fs::read(external.join("ROOT.war")).unwrap(),
            b"live application"
        );
        assert_eq!(
            std::fs::read_to_string(ctx2.base.join("webapps/blog/index.jsp")).unwrap(),
            "mine"
        );
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn log_scan_collects_severe_and_warning_lines() {
        let d = temp("logs");
        std::fs::write(
            d.join("catalina.2026-11-27.log"),
            "27-Nov-2026 10:00:00.000 INFO [main] a.B.c started\n\
             27-Nov-2026 10:00:01.000 SEVERE [main] a.B.c It broke\n\
             java.lang.Exception: x\n\
             27-Nov-2026 10:00:02.000 WARNING [main] a.B.d careful\n",
        )
        .unwrap();
        std::fs::write(d.join("localhost_access_log.txt"), "SEVERE: not a log line").unwrap();
        let (severe, warnings, tail) = scan_logs(&d);
        assert_eq!(severe.len(), 1);
        assert!(severe[0].contains("It broke"));
        assert_eq!(warnings.len(), 1);
        assert_eq!(tail.len(), 4);
        let _ = std::fs::remove_dir_all(&d);
    }
}
