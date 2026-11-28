//! Best-effort, bounded session diagnostics. Never serialize command arguments,
//! configuration files, SQL, HTTP bodies, cookies or complete operation reports.
use chrono::Utc;
use regex::Regex;
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const LIMIT: u64 = 2 * 1024 * 1024;
static LOGGER: OnceLock<Mutex<Logger>> = OnceLock::new();
static EARLY_SECRETS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
static PANIC_HOOK: OnceLock<()> = OnceLock::new();
static ENV_SECRETS: OnceLock<()> = OnceLock::new();

fn session_log_path(work: &Path) -> PathBuf {
    work.join("logs").join(format!(
        "session-{}-{}.jsonl",
        Utc::now().format("%Y%m%dT%H%M%S%.3fZ"),
        std::process::id()
    ))
}

fn work_logs_key(work: &Path) -> Option<String> {
    crate::safety_io::normalized(work)
        .ok()
        .map(|p| p.join("logs").to_string_lossy().to_ascii_lowercase())
}

fn logger_work_logs_key(logger: &Logger) -> Option<String> {
    logger
        .path
        .parent()
        .and_then(|logs| logs.parent())
        .and_then(work_logs_key)
}

fn install_panic_hook() {
    PANIC_HOOK.get_or_init(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            record("panic", "application", &info.to_string());
            previous(info);
        }));
    });
}

/// Once the logger exists: registering before that would record nothing,
/// yet mark the environment as done for good.
fn register_env_secrets() {
    if LOGGER.get().is_none() {
        return;
    }
    ENV_SECRETS.get_or_init(|| {
        for key in ["XAMPP_TOOLBOX_DB_PASSWORD", "MYSQL_PWD"] {
            if let Ok(value) = std::env::var(key) {
                register_secrets(&[value]);
            }
        }
    });
}

fn open_session_log(work: &Path, application: &str, record_startup: bool) {
    let logs_dir = work.join("logs");
    prune_logs(&logs_dir, std::time::SystemTime::now());
    let new_path = session_log_path(work);
    let target_key = work_logs_key(work);

    if let Some(logger) = LOGGER.get() {
        let mut logger = logger.lock().unwrap_or_else(|e| e.into_inner());
        if logger_work_logs_key(&logger) == target_key {
            return;
        }
        logger.file.take();
        logger.path = new_path;
        logger.bytes = 0;
        logger.error = None;
        if let Err(e) = logger.reopen() {
            logger.error = Some(e.to_string());
        }
        logger.write(
            "work_root_changed",
            application,
            &format!("work={}", work.display()),
        );
        return;
    }

    let _ = LOGGER.set(Mutex::new(Logger::open(new_path, LIMIT)));
    // Before anything is written to the new log.
    register_env_secrets();
    if record_startup {
        record(
            "startup",
            application,
            &format!(
                "version={} commit={} os={} arch={} work={}",
                env!("CARGO_PKG_VERSION"),
                env!("XAMPP_TOOLBOX_GIT_SHA"),
                std::env::consts::OS,
                std::env::consts::ARCH,
                work.display()
            ),
        );
    }
}

#[derive(Clone, Serialize)]
pub struct Status {
    pub path: PathBuf,
    pub error: Option<String>,
}

struct Logger {
    path: PathBuf,
    file: Option<File>,
    bytes: u64,
    limit: u64,
    error: Option<String>,
}

/// Redact registered secrets and common credential patterns before presenting or saving text.
pub fn sanitize(text: &str) -> String {
    redact_with_secrets(text, &registered_secrets())
}

/// Log records can expand during replacement; cap every intermediate result.
pub fn sanitize_bounded(text: &str, limit: usize) -> Option<String> {
    redact_limited(text, &registered_secrets(), Some(limit))
}

fn registered_secrets() -> Vec<String> {
    let mut secrets = EARLY_SECRETS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    for key in ["XAMPP_TOOLBOX_DB_PASSWORD", "MYSQL_PWD"] {
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() {
                secrets.push(value);
            }
        }
    }
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets
}

fn redact_with_secrets(text: &str, secrets: &[String]) -> String {
    redact_limited(text, secrets, None).expect("unbounded redaction always returns text")
}

fn redact_limited(text: &str, secrets: &[String], limit: Option<usize>) -> Option<String> {
    let within_limit = |text: &str| !limit.is_some_and(|limit| text.len() > limit);
    if !within_limit(text) {
        return None;
    }
    let mut text = text.to_owned();
    // Longest first, so a short password cannot expose the tail of a longer one.
    for secret in secrets {
        text = text.replace(secret, "[REDACTED]");
        if !within_limit(&text) {
            return None;
        }
    }
    static ASSIGNMENT: OnceLock<Regex> = OnceLock::new();
    static AUTH: OnceLock<Regex> = OnceLock::new();
    static URL: OnceLock<Regex> = OnceLock::new();
    text = AUTH
        .get_or_init(|| Regex::new(r"(?i)\b(Bearer|Basic)\s+\S+").unwrap())
        .replace_all(&text, "${1} [REDACTED]")
        .into_owned();
    if !within_limit(&text) {
        return None;
    }
    text = ASSIGNMENT.get_or_init(|| Regex::new(r#"(?i)((?:password|passwd|pwd|secret|token|cookie|authorization)[\w-]*\s*[=:]\s*)(?:"[^"\r\n]*"|'[^'\r\n]*'|[^\s,;&]+)"#).unwrap())
            .replace_all(&text, "${1}[REDACTED]").into_owned();
    if !within_limit(&text) {
        return None;
    }
    text = URL
        .get_or_init(|| Regex::new(r"(?i)(https?://)[^/\s@]+@").unwrap())
        .replace_all(&text, "${1}[REDACTED]@")
        .into_owned();
    within_limit(&text).then_some(text)
}

impl Logger {
    fn open(path: PathBuf, limit: u64) -> Self {
        let mut logger = Self {
            path,
            file: None,
            bytes: 0,
            limit,
            error: None,
        };
        if let Err(e) = logger.reopen() {
            logger.error = Some(e.to_string());
        }
        logger
    }

    fn reopen(&mut self) -> io::Result<()> {
        std::fs::create_dir_all(self.path.parent().unwrap())?;
        self.file = Some(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?,
        );
        self.bytes = self.file.as_ref().unwrap().metadata()?.len();
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file.take();
        let old = self.path.with_extension("jsonl.1");
        let older = self.path.with_extension("jsonl.2");
        if older.exists() {
            std::fs::remove_file(&older)?;
        }
        if old.exists() {
            std::fs::rename(&old, &older)?;
        }
        std::fs::rename(&self.path, old)?;
        self.reopen()
    }

    fn redact(&self, text: &str) -> String {
        sanitize(text).chars().take(16_384).collect()
    }

    fn write(&mut self, event: &str, operation: &str, message: &str) {
        let line = serde_json::json!({
            "time": Utc::now().to_rfc3339(), "pid": std::process::id(),
            "event": self.redact(event), "operation": self.redact(operation),
            "message": self.redact(message),
        })
        .to_string()
            + "\n";
        let result = (|| -> io::Result<()> {
            if self.file.is_none() {
                self.reopen()?;
            }
            if self.bytes + line.len() as u64 > self.limit {
                self.rotate()?;
            }
            let file = self.file.as_mut().unwrap();
            file.write_all(line.as_bytes())?;
            file.flush()?;
            self.bytes += line.len() as u64;
            Ok(())
        })();
        self.error = result.err().map(|e| e.to_string());
    }
}

/// The build's own version/commit, for anything that wants to show "what am
/// I actually running" without re-deriving it — the UI's footer, in
/// particular, since a bare version number can't tell two builds that
/// happen to share one apart (see the `startup` log line above).
pub fn build_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn build_commit() -> &'static str {
    env!("XAMPP_TOOLBOX_GIT_SHA")
}

pub fn init(work: &Path, application: &str) -> Status {
    install_panic_hook();
    open_session_log(work, application, true);
    status().unwrap_or(Status {
        path: session_log_path(work),
        error: Some("diagnostics logger failed to initialize".into()),
    })
}

/// Moves session logging to `{work}/logs` when the operator changes work root.
pub fn set_work_root(work: &Path, application: &str) {
    if LOGGER.get().is_none() {
        init(work, application);
        return;
    }
    install_panic_hook();
    open_session_log(work, application, false);
    register_env_secrets();
}

/// Recognized session filenames shared by pruning and read-only log discovery.
pub fn is_session_log_name(name: &str) -> bool {
    static NAME: OnceLock<Regex> = OnceLock::new();
    NAME.get_or_init(|| Regex::new(r"^session-\d{8}T\d{6}\.\d{3}Z-\d+\.jsonl(?:\.[12])?$").unwrap())
        .is_match(name)
}

// Only our regular session files older than 30 days. Never follow directory
// links or remove reports, journals, credentials or other user files.
fn prune_logs(dir: &Path, now: std::time::SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file())
            || !is_session_log_name(&entry.file_name().to_string_lossy())
        {
            continue;
        }
        let expired = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age.as_secs() > 30 * 24 * 60 * 60);
        if expired {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Values stay in process memory solely to scrub diagnostic text.
pub fn register_secrets(values: &[String]) {
    let mut early = EARLY_SECRETS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for value in values.iter().filter(|s| !s.is_empty()) {
        if !early.contains(value) {
            early.push(value.clone());
        }
    }
    drop(early);
}

pub fn record(event: &str, operation: &str, message: &str) {
    if let Some(logger) = LOGGER.get() {
        logger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write(event, operation, message);
    }
}

pub fn status() -> Option<Status> {
    LOGGER.get().map(|logger| {
        let logger = logger.lock().unwrap_or_else(|e| e.into_inner());
        Status {
            path: logger.path.clone(),
            error: logger.error.clone(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD_WORK: &str = "XAMPP_TOOLBOX_DIAGNOSTICS_TEST_CHILD_WORK";

    /// The logger is a process-wide OnceLock, so the real startup order is
    /// only seen in a fresh process: this test runs itself as one.
    #[test]
    fn environment_secrets_are_redacted_from_the_first_session_log() {
        const SECRET: &str = "fixture-ENV-SECRET-61083";
        if let Ok(work) = std::env::var(CHILD_WORK) {
            let status = init(Path::new(&work), "fixture");
            assert!(status.error.is_none(), "{:?}", status.error);
            record("fixture", "fixture", &format!("server said {SECRET}"));
            return;
        }
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-diag-env-{:016x}",
            rand::random::<u64>()
        ));
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "diagnostics::tests::environment_secrets_are_redacted_from_the_first_session_log",
                "--test-threads=1",
            ])
            .env(CHILD_WORK, &work)
            .env("XAMPP_TOOLBOX_DB_PASSWORD", SECRET)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let logged: String = std::fs::read_dir(work.join("logs"))
            .unwrap()
            .flatten()
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .collect();
        assert!(logged.contains("server said [REDACTED]"), "{logged}");
        assert!(!logged.contains(SECRET), "{logged}");
        std::fs::remove_dir_all(work).unwrap();
    }
    #[test]
    fn records_gate_failures_redacts_secrets_and_rotates_without_losing_latest_event() {
        let dir =
            std::env::temp_dir().join(format!("xampp-diagnostics-{:016x}", rand::random::<u64>()));
        let path = dir.join("session-test.jsonl");
        let mut logger = Logger::open(path.clone(), 1100);
        register_secrets(&["raw special '$ credential".into()]);
        logger.write(
            "failed",
            "php_switch",
            "phase gate blocked: C:\\xampp\\php-previous-8.2.12 is still there\nnext line",
        );
        logger.write("failed", "probe", "raw special '$ credential password=hidden token='other secret' https://root:pass@localhost Basic abcdef");
        let contents = std::fs::read_to_string(&path).unwrap();
        assert_eq!(contents.lines().count(), 2);
        for line in contents.lines() {
            serde_json::from_str::<serde_json::Value>(line).unwrap();
        }
        assert!(contents.contains("phase gate blocked"));
        for secret in [
            "raw special",
            "hidden",
            "other secret",
            "root:pass",
            "abcdef",
        ] {
            assert!(!contents.contains(secret));
        }
        for _ in 0..30 {
            logger.write("progress", "test", &"x".repeat(180));
        }
        logger.write("failed", "php_switch", "latest failure");
        assert!(logger.error.is_none());
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("latest failure"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        drop(logger);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unavailable_log_destination_is_reported_without_panicking() {
        let dir =
            std::env::temp_dir().join(format!("xampp-diagnostics-{:016x}", rand::random::<u64>()));
        std::fs::write(&dir, "file instead of directory").unwrap();
        let mut logger = Logger::open(dir.join("session.jsonl"), LIMIT);
        logger.write("failed", "test", "safe error");
        assert!(logger.error.is_some());
        std::fs::remove_file(dir).unwrap();
    }

    #[test]
    fn work_logs_key_normalizes_paths_for_comparison() {
        let a = work_logs_key(Path::new(r"D:\work-a")).unwrap();
        let b = work_logs_key(Path::new(r"d:\work-a\")).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn retention_removes_only_old_owned_session_files() {
        let dir =
            std::env::temp_dir().join(format!("xampp-diagnostics-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let owned = dir.join("session-20260101T000000.000Z-123.jsonl.1");
        let unrelated = dir.join("notes.jsonl");
        std::fs::write(&owned, "old session").unwrap();
        std::fs::write(&unrelated, "keep").unwrap();
        prune_logs(&dir, std::time::SystemTime::now());
        assert!(owned.exists());
        prune_logs(
            &dir,
            std::time::SystemTime::now() + std::time::Duration::from_secs(31 * 86400),
        );
        assert!(!owned.exists());
        assert!(unrelated.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
