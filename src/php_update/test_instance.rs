//! Test instances: a copy of an install's `apache` and `php` folders, for
//! trying the PHP switch, rollback and recovery for real without going near
//! the install it came from.
//!
//! Creating one only reads the source. In the copy, every reference to the
//! source folder in Apache's configs and `php.ini` (absolute or
//! drive-relative) points at the copy, Apache listens on
//! `127.0.0.1:<port>` only, and SSL is switched off (no port 443), or with
//! `ssl_port` moved to `127.0.0.1:<ssl_port>` for trying local HTTPS. Its
//! Apache runs as a process this app starts and stops, not as a Windows
//! service, with `PATH` naming the copy's `php` folder instead of the
//! source's. The marker file `xampp-toolbox-test-instance.json` is what
//! makes the switch use that process instead of the service.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::prepare::{copy_tree, dir_reference_forms, rewrite_dir_references, test_path_env};
use crate::error::{MigrateError, Result};

pub const MARKER_FILE: &str = "xampp-toolbox-test-instance.json";
const PROCESS_FILE: &str = "xampp-toolbox-test-instance-httpd.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestInstance {
    pub source: PathBuf,
    pub port: u16,
    /// HTTPS kept, on `127.0.0.1:<ssl_port>` (local HTTPS testing).
    #[serde(default)]
    pub ssl_port: Option<u16>,
    pub created_at: DateTime<Utc>,
}

pub fn load(root: &Path) -> Option<TestInstance> {
    serde_json::from_slice(&std::fs::read(root.join(MARKER_FILE)).ok()?).ok()
}

pub fn is_test_instance(root: &Path) -> bool {
    load(root).is_some()
}

/// Before acting on a folder as a test instance, which skips the
/// production-write check and controls a process instead of the services.
/// The marker alone isn't proof: a folder a Windows service runs from is a
/// real install, whatever files are in it.
pub fn require_genuine(root: &Path) -> Result<()> {
    let services = crate::services::services_running_from(root)?;
    if !services.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "{} has a test-instance marker ({MARKER_FILE}), but the Windows service(s) {} run from it, \
             so it's a real install. Nothing was changed; delete that marker file if it doesn't belong there",
            root.display(),
            services.join(", ")
        )));
    }
    Ok(())
}

/// Copies `source`'s `apache` and `php` folders (Apache's logs left out) to
/// `dest`, which must not exist yet, plus XAMPP's start page and dashboard,
/// and adjusts the copy as described above. Reads `source` only.
pub fn create(
    source: &Path,
    dest: &Path,
    port: u16,
    ssl_port: Option<u16>,
) -> Result<TestInstance> {
    if !crate::discover::is_probable_xampp(source) {
        return Err(MigrateError::InstallNotFound(source.display().to_string()));
    }
    if dest.exists() {
        return Err(MigrateError::GateBlocked(format!(
            "{} already exists; choose a new folder for the test instance",
            dest.display()
        )));
    }
    crate::safety_io::separate(source, dest)?;
    for p in std::iter::once(port).chain(ssl_port) {
        if p < 1024 || p == 3306 {
            return Err(MigrateError::GateBlocked(format!(
                "choose a port from 1024 up, not {p}"
            )));
        }
    }
    if ssl_port == Some(port) {
        return Err(MigrateError::GateBlocked(
            "the HTTP and HTTPS ports must differ".into(),
        ));
    }

    let apache = dest.join("apache");
    std::fs::create_dir_all(&apache)?;
    for entry in std::fs::read_dir(source.join("apache"))? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().eq_ignore_ascii_case("logs") {
            continue;
        }
        crate::jobs::report_progress(&format!("Copying apache\\{}", name.to_string_lossy()));
        copy_tree(&entry.path(), &apache.join(&name))?;
    }
    std::fs::create_dir_all(apache.join("logs"))?;
    crate::jobs::report_progress("Copying php");
    copy_tree(&source.join("php"), &dest.join("php"))?;
    std::fs::create_dir_all(dest.join("mysql"))?;
    std::fs::create_dir_all(dest.join("tmp"))?;
    let htdocs = dest.join("htdocs");
    std::fs::create_dir_all(&htdocs)?;
    for name in ["index.php", "dashboard"] {
        let from = source.join("htdocs").join(name);
        if from.exists() {
            copy_tree(&from, &htdocs.join(name))?;
        }
    }

    let forms = dir_reference_forms(source);
    let dest_fwd = dest.display().to_string().replace('\\', "/");
    let mut configs: Vec<PathBuf> = walkdir::WalkDir::new(apache.join("conf"))
        .into_iter()
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(std::io::Error::other)?
        .into_iter()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("conf"))
        })
        .collect();
    configs.push(dest.join("php").join("php.ini"));
    for path in &configs {
        let text = std::fs::read_to_string(path)?;
        let rewritten: String = text
            .lines()
            .map(|l| rewrite_dir_references(l, &forms, &dest_fwd) + "\n")
            .collect();
        std::fs::write(path, rewritten)?;
    }
    let httpd_conf = apache.join("conf").join("httpd.conf");
    let text = std::fs::read_to_string(&httpd_conf)?;
    std::fs::write(
        &httpd_conf,
        isolate_httpd_conf(&text, port, ssl_port.is_some()),
    )?;
    if let Some(ssl_port) = ssl_port {
        for rel in ["extra/httpd-ssl.conf", "extra/httpd-vhosts.conf"] {
            let path = apache.join("conf").join(rel);
            match std::fs::read_to_string(&path) {
                Ok(text) => std::fs::write(&path, isolate_ssl_conf(&text, ssl_port))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    let instance = TestInstance {
        source: source.to_path_buf(),
        port,
        ssl_port,
        created_at: Utc::now(),
    };
    crate::safety_io::atomic_write(
        &dest.join(MARKER_FILE),
        &serde_json::to_vec_pretty(&instance)?,
    )?;
    Ok(instance)
}

/// Every active `Listen` becomes `Listen 127.0.0.1:<port>` (once) and the
/// SSL include is commented out (unless `keep_ssl`; see
/// `isolate_ssl_conf`), so the copy can't take 80 or 443.
pub(crate) fn isolate_httpd_conf(text: &str, port: u16, keep_ssl: bool) -> String {
    let mut out = String::new();
    let mut listened = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("listen ") || lower.starts_with("listen\t") {
            if !listened {
                out.push_str(&format!("Listen 127.0.0.1:{port}\n"));
                listened = true;
            }
            out.push_str(&format!("# test instance: {line}\n"));
        } else if !keep_ssl && lower.starts_with("include") && lower.contains("httpd-ssl.conf") {
            out.push_str(&format!("# test instance: {line}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !listened {
        out.push_str(&format!("Listen 127.0.0.1:{port}\n"));
    }
    out
}

/// For an instance that keeps HTTPS: the first active `Listen` becomes
/// `Listen 127.0.0.1:<ssl_port>` (others are commented out), and `:443` in
/// `<VirtualHost ...>` lines becomes `:<ssl_port>`.
pub(crate) fn isolate_ssl_conf(text: &str, ssl_port: u16) -> String {
    let mut out = String::new();
    let mut listened = false;
    for line in text.lines() {
        let lower = line.trim_start().to_ascii_lowercase();
        if lower.starts_with("listen ") || lower.starts_with("listen\t") {
            if !listened {
                out.push_str(&format!("Listen 127.0.0.1:{ssl_port}\n"));
                listened = true;
            }
            out.push_str(&format!("# test instance: {line}\n"));
        } else if lower.starts_with("<virtualhost") {
            out.push_str(&line.replace(":443", &format!(":{ssl_port}")));
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Starting and stopping an install's Apache: the Windows service for a
/// real install, a process for a test instance.
pub trait ApacheControl {
    fn stop(&self) -> Result<()>;
    fn start(&self) -> Result<()>;
    /// Whether it is running now. A state that can't be read, or is on its
    /// way somewhere (pending), is an error rather than a guess.
    fn running(&self) -> Result<bool>;
    /// `httpd -t` on the install's own config, as Apache will run it.
    fn config_test(&self) -> Result<()>;
    fn describe(&self) -> String;
}

/// The test instance's Apache, run as `httpd.exe -X` (one process) and
/// tracked by PID and creation time so a reused PID is never stopped.
pub struct InstanceApache {
    pub root: PathBuf,
    pub instance: TestInstance,
}

impl InstanceApache {
    pub fn for_root(root: &Path) -> Option<Self> {
        Some(Self {
            root: root.to_path_buf(),
            instance: load(root)?,
        })
    }

    fn httpd(&self) -> PathBuf {
        self.root.join("apache").join("bin").join("httpd.exe")
    }

    fn conf(&self) -> PathBuf {
        self.root.join("apache").join("conf").join("httpd.conf")
    }

    fn process_file(&self) -> PathBuf {
        self.root.join(PROCESS_FILE)
    }

    pub fn is_running(&self) -> bool {
        crate::owned_process::OwnedProcess::load(&self.process_file()).is_some_and(|p| p.matches())
    }

    /// `PATH` with the source install's `php` folder swapped for this
    /// instance's, as the switch will look on a real install.
    pub fn path_env(&self) -> std::ffi::OsString {
        test_path_env(
            &std::env::var_os("PATH").unwrap_or_default(),
            &self.instance.source.join("php"),
            &self.root.join("php"),
        )
        .0
    }
}

/// `httpd -t` for an install's own config. `path` overrides `PATH` (test
/// instances).
/// Runs `httpd <flag>` on the install's own config; success and the output.
fn run_httpd(
    httpd: &Path,
    root: &Path,
    path: Option<std::ffi::OsString>,
    flag: &str,
) -> Result<(bool, String)> {
    let apache = root.join("apache");
    let mut cmd = crate::platform::command(httpd);
    cmd.args([
        flag,
        "-d",
        &apache.to_string_lossy(),
        "-f",
        &apache.join("conf").join("httpd.conf").to_string_lossy(),
    ])
    .current_dir(apache.join("bin"));
    if let Some(path) = path {
        cmd.env("PATH", path);
    }
    let out = cmd
        .output()
        .map_err(|e| MigrateError::ToolMissing(format!("{}: {e}", httpd.display())))?;
    Ok((
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    ))
}

/// `httpd -S`: how Apache maps ports and names to virtual hosts (with the
/// file and line of each). Reads only.
pub fn vhost_map(httpd: &Path, root: &Path, path: Option<std::ffi::OsString>) -> Result<String> {
    let (ok, text) = run_httpd(httpd, root, path, "-S")?;
    if ok {
        Ok(text)
    } else {
        Err(MigrateError::GateBlocked(format!(
            "httpd -S failed: {}",
            text.trim()
        )))
    }
}

pub fn config_test(httpd: &Path, root: &Path, path: Option<std::ffi::OsString>) -> Result<()> {
    let (ok, text) = run_httpd(httpd, root, path, "-t")?;
    if ok && text.contains("Syntax OK") {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(format!(
            "Apache's configuration check failed: {}",
            text.trim()
        )))
    }
}

impl ApacheControl for InstanceApache {
    fn stop(&self) -> Result<()> {
        if let Some(process) = crate::owned_process::OwnedProcess::load(&self.process_file()) {
            process.stop()?;
        }
        let _ = std::fs::remove_file(self.process_file());
        wait_for_port(self.instance.port, true, Duration::from_secs(15))
    }

    fn start(&self) -> Result<()> {
        if self.is_running() {
            return Ok(());
        }
        let port = self.instance.port;
        if !crate::ports::is_port_free(port) {
            return Err(MigrateError::GateBlocked(format!(
                "port {port} is in use, so the test instance's Apache can't start"
            )));
        }
        let apache = self.root.join("apache");
        // Apache outlives this process. Had it inherited our stdout/stderr,
        // whatever reads our output (a script, a pipe) would wait for it to
        // exit, i.e. forever.
        stop_std_handles_being_inherited();
        let child = crate::platform::command(self.httpd())
            .args([
                "-X",
                "-d",
                &apache.to_string_lossy(),
                "-f",
                &self.conf().to_string_lossy(),
            ])
            .current_dir(apache.join("bin"))
            .env("PATH", self.path_env())
            .env("PHPRC", self.root.join("php"))
            .env("PHP_INI_SCAN_DIR", "")
            .env_remove("MYSQL_PWD")
            .env_remove("XAMPP_TOOLBOX_DB_PASSWORD")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| MigrateError::ToolMissing(format!("{}: {e}", self.httpd().display())))?;
        let startup = crate::owned_process::StartupChild::new(child, self.process_file());
        let process = crate::owned_process::OwnedProcess::capture(
            startup.child.id(),
            &self.httpd(),
            &self.conf(),
        )?;
        process.save(&self.process_file())?;
        wait_for_port(port, false, Duration::from_secs(30)).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "the test instance's Apache didn't start; see {}",
                apache.join("logs").join("error.log").display()
            ))
        })?;
        if !process.owns_port(port) {
            let _ = process.stop();
            return Err(MigrateError::GateBlocked(format!(
                "something else answered on port {port}, not the test instance's Apache"
            )));
        }
        startup.commit();
        Ok(())
    }

    fn config_test(&self) -> Result<()> {
        config_test(&self.httpd(), &self.root, Some(self.path_env()))
    }

    fn running(&self) -> Result<bool> {
        Ok(self.is_running())
    }

    fn describe(&self) -> String {
        format!(
            "test instance Apache on 127.0.0.1:{} ({})",
            self.instance.port,
            self.root.display()
        )
    }
}

/// Clears the inherit flag on this process's stdin, stdout and stderr.
/// Children that should share them still get them: `Stdio::inherit`
/// duplicates the handle as inheritable for that child only.
#[cfg(windows)]
fn stop_std_handles_being_inherited() {
    use windows_sys::Win32::Foundation::{
        SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle returns a handle owned by this process (or
        // null/invalid, skipped); SetHandleInformation only changes a flag.
        unsafe {
            let handle = GetStdHandle(id);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

#[cfg(not(windows))]
fn stop_std_handles_being_inherited() {}

/// Waits until `port` is free (`want_free`) or taken.
fn wait_for_port(port: u16, want_free: bool, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if crate::ports::is_port_free(port) == want_free {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(MigrateError::Other(format!(
        "port {port} didn't become {} in time",
        if want_free { "free" } else { "taken" }
    )))
}

/// A real install's Apache Windows service.
pub struct ServiceApache {
    pub root: PathBuf,
    pub name: String,
}

const SERVICE_TIMEOUT: Duration = Duration::from_secs(60);

impl ApacheControl for ServiceApache {
    fn stop(&self) -> Result<()> {
        crate::elevation::require_elevated("Stopping Apache")?;
        crate::services::request_service_state(&self.name, false)?;
        crate::services::wait_for_service_state(&self.name, false, SERVICE_TIMEOUT)
    }

    fn start(&self) -> Result<()> {
        crate::elevation::require_elevated("Starting Apache")?;
        crate::services::request_service_state(&self.name, true)?;
        crate::services::wait_for_service_state(&self.name, true, SERVICE_TIMEOUT)
    }

    fn config_test(&self) -> Result<()> {
        config_test(
            &self.root.join("apache").join("bin").join("httpd.exe"),
            &self.root,
            None,
        )
    }

    fn running(&self) -> Result<bool> {
        crate::services::service_running(&self.name)
    }

    fn describe(&self) -> String {
        format!("Windows service {}", self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_undecodable_config_cannot_produce_a_usable_test_instance() {
        let base = std::env::temp_dir().join(format!(
            "xampp-instance-encoding-{:016x}",
            rand::random::<u64>()
        ));
        let source = base.join("source");
        for dir in ["apache/conf", "mysql", "php", "htdocs"] {
            std::fs::create_dir_all(source.join(dir)).unwrap();
        }
        std::fs::write(source.join("apache/conf/httpd.conf"), b"Listen 80\n#\xff\n").unwrap();
        std::fs::write(source.join("php/php.ini"), b"extension_dir=ext\n").unwrap();
        let before = crate::file_inventory::FileInventory::capture(&source).unwrap();
        let dest = base.join("instance");
        assert!(create(&source, &dest, 8181, None).is_err());
        assert!(!dest.join(MARKER_FILE).exists());
        before.verify(&source).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn copy_listens_on_loopback_only_without_ssl() {
        let conf = "ServerRoot \"C:/t/apache\"\nListen 80\n#Listen 12.34.56.78:80\nListen 443\n\
                    Include conf/extra/httpd-xampp.conf\nInclude conf/extra/httpd-ssl.conf\n";
        let kept = isolate_httpd_conf(conf, 8181, true);
        assert!(
            kept.lines()
                .any(|l| l == "Include conf/extra/httpd-ssl.conf"),
            "{kept}"
        );
        let ssl = isolate_ssl_conf(
            "Listen 443\n#Listen 8443\n<VirtualHost _default_:443>\n</VirtualHost>\n",
            8443,
        );
        assert_eq!(
            ssl,
            "Listen 127.0.0.1:8443\n# test instance: Listen 443\n#Listen 8443\n<VirtualHost _default_:8443>\n</VirtualHost>\n"
        );
        let out = isolate_httpd_conf(conf, 8181, false);
        let active: Vec<&str> = out
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect();
        assert_eq!(
            active,
            [
                "ServerRoot \"C:/t/apache\"",
                "Listen 127.0.0.1:8181",
                "Include conf/extra/httpd-xampp.conf"
            ]
        );
    }

    #[test]
    fn creating_refuses_an_existing_folder_and_low_ports() {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-instance-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let source = root.join("xampp");
        for d in ["apache", "mysql", "php", "htdocs"] {
            std::fs::create_dir_all(source.join(d)).unwrap();
        }
        let taken = root.join("taken");
        std::fs::create_dir_all(&taken).unwrap();
        assert!(create(&source, &taken, 8181, None).is_err());
        assert!(create(&source, &root.join("fresh"), 80, None).is_err());
        assert!(
            create(&source, &source.join("inside"), 8181, None).is_err(),
            "can't be inside the source"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
