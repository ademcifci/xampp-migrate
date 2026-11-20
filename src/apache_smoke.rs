use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Duration;

use regex::Regex;
use serde::Serialize;

use crate::error::{MigrateError, Result};
use crate::ports::is_port_free;
use crate::stage::staged_xampp_root;

#[derive(Debug, Clone, Serialize)]
pub struct SmokeResult {
    pub url: String,
    pub body_matches: bool,
    pub document_root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The staged Apache's paths, after checking it's isolated on 8080.
fn staged_apache(work_root: &Path, staged_version: &str) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let stage = staged_xampp_root(work_root, staged_version);
    let conf = stage.join("apache\\conf\\httpd.conf");
    let httpd = stage.join("apache\\bin\\httpd.exe");
    let apache_dir = stage.join("apache");
    let text = std::fs::read_to_string(&conf).map_err(MigrateError::from)?;
    if !text.contains("Listen 127.0.0.1:8080") {
        return Err(MigrateError::GateBlocked(
            "staged Apache must listen on 127.0.0.1:8080; run test isolate first".into(),
        ));
    }
    // Before the test Apache (or its smoke test) can start or write anything.
    crate::isolate::require_isolated_stage(&stage)?;
    Ok((httpd, apache_dir, conf))
}

fn spawn_staged_apache(httpd: &Path, apache_dir: &Path, conf: &Path) -> Result<Child> {
    crate::platform::command(httpd)
        .args([
            "-X",
            "-d",
            &apache_dir.to_string_lossy(),
            "-f",
            &conf.to_string_lossy(),
        ])
        .current_dir(httpd.parent().unwrap())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))
}

/// `DocumentRoot` from the staged `httpd.conf`, or `stage/htdocs` when unset.
/// Accepts quoted or unquoted values; a relative value is resolved against
/// the Apache folder (`ServerRoot` in XAMPP's layout). A value that starts
/// with Apache's `${SRVROOT}` macro (some vendor builds use it instead of a
/// literal path) is expanded against the Apache folder too, rather than
/// read as literal text containing a `$` — which would never equal a known
/// root and would silently defeat the isolation check below.
pub fn document_root_from_httpd(httpd_conf: &Path, stage: &Path) -> PathBuf {
    let text = std::fs::read_to_string(httpd_conf).unwrap_or_default();
    let re = Regex::new(r#"(?m)^\s*DocumentRoot\s+(?:"([^"]+)"|(\S+))"#).unwrap();
    let Some(m) = re.captures(&text) else {
        return stage.join("htdocs");
    };
    let raw = m.get(1).or_else(|| m.get(2)).unwrap().as_str();
    let apache_dir = stage.join("apache");
    if let Some(rest) = raw.strip_prefix("${SRVROOT}") {
        return apache_dir.join(rest.trim_start_matches(['/', '\\']));
    }
    let value = PathBuf::from(raw);
    if value.is_absolute() {
        value
    } else {
        apache_dir.join(value)
    }
}

/// True if `doc_root` is inside the staged XAMPP tree. A `DocumentRoot`
/// outside it (a custom one that `isolate` didn't rewrite) may be a real
/// production folder, so the smoke test must not write there.
pub(crate) fn document_root_inside_stage(doc_root: &Path, stage: &Path) -> bool {
    match (
        crate::safety_io::normalized(doc_root),
        crate::safety_io::normalized(stage),
    ) {
        (Ok(d), Ok(s)) => d.starts_with(s),
        _ => false,
    }
}

pub fn apache_smoke_test(work_root: &Path, staged_version: &str) -> Result<SmokeResult> {
    let _operation = crate::safety_io::operation_lock(work_root)?;
    let stage = staged_xampp_root(work_root, staged_version);
    let _ = crate::apache_php_preload::apply(&stage);
    let (httpd, apache_dir, conf) = staged_apache(work_root, staged_version)?;
    if let Some(holder) = crate::ports::port_holder(8080) {
        return Err(MigrateError::Other(format!(
            "{}; the test web server needs it",
            crate::ports::port_in_use_message(8080, &holder)
        )));
    }

    let doc_root = document_root_from_httpd(&conf, &stage);
    if !document_root_inside_stage(&doc_root, &stage) {
        return Ok(SmokeResult {
            url: "http://127.0.0.1:8080/".into(),
            body_matches: false,
            document_root: doc_root.display().to_string(),
            http_status: None,
            body_preview: None,
            detail: Some(format!(
                "the test stack's DocumentRoot {} is outside {}; it may be a production folder, so no \
                 test file was written. Point DocumentRoot in {} at a folder inside the test stack.",
                doc_root.display(),
                stage.display(),
                conf.display()
            )),
        });
    }
    let token = format!("xampp-toolbox-smoke-{}", uuid_simple());
    let test_file = doc_root.join(format!("{token}.txt"));
    if let Some(parent) = test_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&test_file, &token)?;

    let mut child = match spawn_staged_apache(&httpd, &apache_dir, &conf) {
        Ok(child) => child,
        Err(e) => {
            std::fs::remove_file(&test_file).ok();
            return Err(e);
        }
    };
    // Ends with this app however it ends (a crash included), and its
    // identity is taken before any wait, so it can't be left running
    // untracked holding 8080 and the staged files.
    let started = crate::owned_process::end_with_this_process(&child)
        .map_err(|e| {
            MigrateError::Other(format!(
                "couldn't tie the test web server to this app, so it was stopped: {e}"
            ))
        })
        .and_then(|()| crate::owned_process::OwnedProcess::capture(child.id(), &httpd, &conf));

    let result = started.and_then(|owned| {
        wait_until_port_busy(8080, Duration::from_secs(45))?;
        if !owned.owns_port(8080) {
            return Err(MigrateError::Other(format!(
                "port 8080 isn't served by the staged Apache this tool started ({})",
                listeners_on(8080)
            )));
        }
        let url = format!("http://127.0.0.1:8080/{token}.txt");
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        let mut http_status = None;
        let mut body_preview = None;
        let mut matches = false;
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(500));
            match client.get(&url).send() {
                Ok(response) => {
                    http_status = Some(response.status().as_u16());
                    let body = response.text().unwrap_or_default();
                    body_preview = Some(body.chars().take(200).collect());
                    if body.trim() == token {
                        matches = true;
                        break;
                    }
                }
                Err(e) => {
                    body_preview = Some(format!("request failed: {e}"));
                }
            }
        }
        let detail = if matches {
            None
        } else {
            Some(format!(
                "wrote {} (DocumentRoot {}); HTTP {} — body starts with: {}",
                test_file.display(),
                doc_root.display(),
                http_status
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "no response".into()),
                body_preview.as_deref().unwrap_or("(empty)")
            ))
        };
        Ok(SmokeResult {
            url,
            body_matches: matches,
            document_root: doc_root.display().to_string(),
            http_status,
            body_preview,
            detail,
        })
    });

    let _ = child.kill();
    let _ = child.wait();
    std::fs::remove_file(test_file).ok();

    result
}

fn test_apache_pid_file(work_root: &Path) -> PathBuf {
    work_root.join("isolated-apache").join("httpd.pid")
}

fn recorded_test_apache(work_root: &Path) -> Option<u32> {
    let owned = crate::owned_process::OwnedProcess::load(
        &test_apache_pid_file(work_root).with_extension("json"),
    )?;
    (owned.belongs_to(work_root, &owned.config, "httpd.exe") && owned.matches())
        .then_some(owned.pid)
}

/// True if the test site this tool started (port 8080) is still running.
pub fn test_apache_is_running(work_root: &Path) -> bool {
    recorded_test_apache(work_root).is_some()
}

/// Starts the staged Apache on 8080 and leaves it running, so the operator
/// can try their sites on the test copy. Already running: returns its PID.
pub fn start_test_apache(work_root: &Path, staged_version: &str) -> Result<u32> {
    let _operation = crate::safety_io::operation_lock(work_root)?;
    if let Some(pid) = recorded_test_apache(work_root) {
        let owned = crate::owned_process::OwnedProcess::load(
            &test_apache_pid_file(work_root).with_extension("json"),
        )
        .unwrap();
        if owned.owns_port(8080) {
            return Ok(pid);
        }
        return Err(MigrateError::GateBlocked(
            "owned Apache is alive but its listener is not ready".into(),
        ));
    }
    // The tracking folder exists before anything is started: a server this
    // tool can't record is one it can't stop later.
    let pid_file = test_apache_pid_file(work_root);
    if let Some(parent) = pid_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let stage = staged_xampp_root(work_root, staged_version);
    let _ = crate::apache_php_preload::apply(&stage);
    let (httpd, apache_dir, conf) = staged_apache(work_root, staged_version)?;
    if let Some(holder) = crate::ports::port_holder(8080) {
        return Err(MigrateError::GateBlocked(format!(
            "{}; the test site needs it",
            crate::ports::port_in_use_message(8080, &holder)
        )));
    }
    let child = spawn_staged_apache(&httpd, &apache_dir, &conf)?;
    // Until the server is up and recorded it ends with this app (a crash
    // included); its identity is saved before the wait for its listener.
    let until_committed = match crate::owned_process::EndsWithThisProcessUntilCommitted::tie(&child)
    {
        Ok(guard) => guard,
        Err(e) => {
            return keep_child_only_if(child, |_| {
                Err(MigrateError::Other(format!(
                    "couldn't tie the test site's web server to this app while it starts, so it was stopped: {e}"
                )))
            })
        }
    };
    let identity = pid_file.with_extension("json");
    let started = keep_child_only_if(child, |pid| {
        let owned = crate::owned_process::OwnedProcess::capture(pid, &httpd, &conf)?;
        owned.save(&identity)?;
        crate::safety_io::atomic_write(&pid_file, pid.to_string().as_bytes())?;
        wait_until_port_busy(8080, Duration::from_secs(30))?;
        if !owned.owns_port(8080) {
            return Err(MigrateError::GateBlocked(format!(
                "port 8080 isn't served by the test site's web server this tool started ({})",
                listeners_on(8080)
            )));
        }
        until_committed.commit().map_err(|e| {
            MigrateError::Other(format!(
                "couldn't let the test site keep running after this app closes, so it was stopped: {e}"
            ))
        })
    });
    if started.is_err() {
        // The child was ended and reaped: its record names no live server.
        std::fs::remove_file(&identity).ok();
        std::fs::remove_file(&pid_file).ok();
    }
    started
}

/// What listens on `port`, for a message: PIDs and program names.
fn listeners_on(port: u16) -> String {
    match crate::owned_process::listening_pids(port) {
        Ok(pids) if pids.is_empty() => "nothing is listening on it".into(),
        Ok(pids) => format!(
            "listening: {}",
            pids.iter()
                .map(|p| crate::ports::describe_pid(*p))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Err(e) => format!("the listening programs couldn't be listed: {e}"),
    }
}

/// Runs `commit` (readiness checks, recording ownership) for a just-started
/// `child`. Any failure kills and reaps the child, so no server outlives a
/// start that reported failure. On success the child is dropped, which
/// doesn't end the process: it keeps serving after this call (and after the
/// app closes) until stop_test_apache.
fn keep_child_only_if(mut child: Child, commit: impl FnOnce(u32) -> Result<()>) -> Result<u32> {
    let pid = child.id();
    match commit(pid) {
        Ok(()) => Ok(pid),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(e)
        }
    }
}

/// Stops the test site started by `start_test_apache`, if it's running.
pub fn stop_test_apache(work_root: &Path) -> Result<()> {
    let _operation = crate::safety_io::operation_lock(work_root)?;
    if let Some(owned) = crate::owned_process::OwnedProcess::load(
        &test_apache_pid_file(work_root).with_extension("json"),
    ) {
        if !owned.belongs_to(work_root, &owned.config, "httpd.exe") {
            return Err(MigrateError::GateBlocked(
                "tracked Apache belongs to a different work folder; no stop sent".into(),
            ));
        }
        owned.stop()?;
        let start = std::time::Instant::now();
        while owned.matches() {
            if start.elapsed() > Duration::from_secs(15) {
                return Err(MigrateError::Other(format!(
                    "the test site (PID {}) didn't stop",
                    owned.pid
                )));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    } else if let Ok(raw) = std::fs::read_to_string(test_apache_pid_file(work_root)) {
        if raw
            .trim()
            .parse()
            .is_ok_and(|pid| crate::test_db::pid_is_process(pid, "httpd.exe"))
        {
            return Err(MigrateError::GateBlocked(
                "legacy Apache PID has no verified identity; stop that test instance manually"
                    .into(),
            ));
        }
    }
    std::fs::remove_file(test_apache_pid_file(work_root).with_extension("json")).ok();
    std::fs::remove_file(test_apache_pid_file(work_root)).ok();
    Ok(())
}

pub(crate) fn wait_until_port_busy(port: u16, timeout: Duration) -> Result<()> {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if !is_port_free(port) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(MigrateError::Other("Apache did not bind to 8080".into()))
}

fn uuid_simple() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{:x}", n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_work(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-toolbox-test-apache-{tag}-{nanos}"))
    }

    #[test]
    fn document_root_is_read_quoted_unquoted_or_relative() {
        let work = temp_work("docroot");
        let stage = work.join("stage");
        let conf = work.join("httpd.conf");
        std::fs::create_dir_all(&work).unwrap();
        for (line, expected) in [
            (
                "DocumentRoot \"D:/sites/live\"",
                PathBuf::from("D:/sites/live"),
            ),
            (
                "  DocumentRoot D:/sites/live",
                PathBuf::from("D:/sites/live"),
            ),
            (
                "DocumentRoot \"htdocs\"",
                stage.join("apache").join("htdocs"),
            ),
            ("#DocumentRoot \"D:/commented\"", stage.join("htdocs")),
        ] {
            std::fs::write(&conf, line).unwrap();
            assert_eq!(document_root_from_httpd(&conf, &stage), expected, "{line}");
        }
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn document_root_resolves_the_srvroot_macro() {
        let work = temp_work("srvroot");
        let stage = work.join("stage");
        let conf = work.join("httpd.conf");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(&conf, "DocumentRoot \"${SRVROOT}/htdocs\"").unwrap();
        assert_eq!(
            document_root_from_httpd(&conf, &stage),
            stage.join("apache").join("htdocs"),
        );
        assert!(document_root_inside_stage(
            &document_root_from_httpd(&conf, &stage),
            &stage,
        ));
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn document_root_outside_the_stage_is_refused() {
        let work = temp_work("docroot-inside");
        let stage = work.join("stage");
        std::fs::create_dir_all(stage.join("htdocs")).unwrap();
        assert!(document_root_inside_stage(&stage.join("htdocs"), &stage));
        assert!(!document_root_inside_stage(
            &work.join("production-htdocs"),
            &stage
        ));
        assert!(!document_root_inside_stage(
            &stage.join("..").join("elsewhere"),
            &stage
        ));
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn stopping_with_no_test_site_is_a_no_op() {
        let work = temp_work("none");
        assert!(!test_apache_is_running(&work));
        stop_test_apache(&work).unwrap();
    }

    #[test]
    fn a_start_that_fails_after_the_spawn_leaves_no_process_behind() {
        // A harmless stand-in for httpd.exe that would otherwise run a minute.
        let child = crate::platform::command("ping.exe")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(crate::test_db::pid_is_process(pid, "ping.exe"));
        let err = keep_child_only_if(child, |_| {
            Err(MigrateError::Other("tracking file not writable".into()))
        })
        .unwrap_err();
        assert!(err.to_string().contains("tracking file"), "{err}");
        assert!(
            !crate::test_db::pid_is_process(pid, "ping.exe"),
            "a failed start must not leave an untracked server running"
        );
    }

    #[test]
    fn an_unusable_tracking_folder_refuses_before_anything_starts() {
        let work = temp_work("tracking-blocked");
        std::fs::create_dir_all(&work).unwrap();
        // A plain file where the tracking folder belongs.
        std::fs::write(work.join("isolated-apache"), "").unwrap();
        // An isolated stage config whose httpd.exe doesn't exist: if the
        // start got as far as spawning it'd fail as a missing tool (or on
        // a busy 8080), not on the tracking folder.
        let conf = staged_xampp_root(&work, "9.9.9").join("apache\\conf\\httpd.conf");
        std::fs::create_dir_all(conf.parent().unwrap()).unwrap();
        std::fs::write(&conf, "Listen 127.0.0.1:8080\n").unwrap();
        let err = start_test_apache(&work, "9.9.9").unwrap_err();
        assert!(matches!(err, MigrateError::Other(_)), "{err}");
        assert!(!test_apache_is_running(&work));
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn a_stale_pid_file_never_kills_whatever_reused_the_pid() {
        // Point the PID file at this test process: not httpd.exe, so it
        // must be treated as not running and left alone.
        let work = temp_work("stale");
        let pid_file = test_apache_pid_file(&work);
        std::fs::create_dir_all(pid_file.parent().unwrap()).unwrap();
        std::fs::write(&pid_file, std::process::id().to_string()).unwrap();
        assert!(!test_apache_is_running(&work));
        stop_test_apache(&work).unwrap();
        assert!(!pid_file.exists(), "the stale PID file is cleared");
        let _ = std::fs::remove_dir_all(&work);
    }
}
