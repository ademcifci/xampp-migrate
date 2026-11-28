//! Best-effort, bounded and redacted server log excerpts for failure reports.
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const BYTES: usize = 8192;
const LINES: usize = 40;

/// A log source associated with the server that failed.
#[derive(Clone, Copy)]
pub enum Server {
    Apache,
    MariaDb,
    Php,
    Tomcat,
}

fn safe_path(path: &Path) -> bool {
    if !path.is_absolute() || path.to_string_lossy().starts_with(r"\\") {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
        const DRIVE_REMOVABLE: u32 = 2;
        const DRIVE_FIXED: u32 = 3;
        let Some(root) = path.ancestors().last() else {
            return false;
        };
        let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
        let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
            return false;
        }
    }
    let mut ancestors: Vec<_> = path.ancestors().collect();
    ancestors.reverse();
    ancestors.into_iter().all(|p| !crate::cutover::is_link(p))
}

/// At most 40 complete lines and 8 KiB after redaction. Missing, unsafe and
/// unreadable files quietly yield no excerpt; failure reporting must not fail.
pub fn tail(path: &Path) -> Option<String> {
    if !safe_path(path) {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let length = file.metadata().ok()?.len();
    let offset = length.saturating_sub(BYTES as u64);
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut bytes = Vec::new();
    file.take(BYTES as u64).read_to_end(&mut bytes).ok()?;
    if offset > 0 {
        let end = bytes.iter().position(|b| *b == b'\n')?;
        bytes.drain(..=end);
    }
    let (text, _) = crate::error::TextEncoding::decode(&bytes);
    let lines: Vec<_> = text.lines().collect();
    let text = lines[lines.len().saturating_sub(LINES)..].join("\n");
    let redacted = crate::diagnostics::sanitize(&text);
    let mut start = redacted.len().saturating_sub(BYTES);
    while !redacted.is_char_boundary(start) {
        start += 1;
    }
    if start > 0 {
        start += redacted[start..].find('\n')? + 1;
    }
    let result = redacted[start..].trim();
    (!result.is_empty()).then(|| result.to_owned())
}

fn read_config(path: &Path) -> Option<String> {
    if !safe_path(path) {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 1024 * 1024 {
        return None;
    }
    Some(crate::error::TextEncoding::decode(&bytes).0)
}

fn php_log(root: &Path) -> Option<PathBuf> {
    let text = read_config(&root.join("php/php.ini"))?;
    let mut section = String::new();
    let mut value = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
        } else if section.is_empty() || section == "php" {
            if let Some((key, val)) = line.split_once('=') {
                if key.trim().eq_ignore_ascii_case("error_log") {
                    let val = val.trim();
                    let parsed = if val.starts_with('"') || val.starts_with('\'') {
                        let quote = val.chars().next().unwrap();
                        val[1..].find(quote).map(|end| &val[1..end + 1])
                    } else {
                        Some(val.split(';').next().unwrap_or("").trim())
                    };
                    value = parsed.map(str::to_owned);
                }
            }
        }
    }
    let value = value?;
    if value.is_empty() || value.eq_ignore_ascii_case("syslog") {
        return None;
    }
    let path = PathBuf::from(value);
    Some(if path.is_absolute() {
        path
    } else {
        root.join("php").join(path)
    })
}

fn tomcat_log(dir: &Path) -> Option<PathBuf> {
    if !safe_path(dir) {
        return None;
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let date = name.strip_prefix("catalina.")?.strip_suffix(".log")?;
            let b = date.as_bytes();
            if b.len() != 10
                || b[4] != b'-'
                || b[7] != b'-'
                || b.iter()
                    .enumerate()
                    .any(|(i, c)| i != 4 && i != 7 && !c.is_ascii_digit())
            {
                return None;
            }
            let path = entry.path();
            if !safe_path(&path) || !std::fs::symlink_metadata(&path).ok()?.is_file() {
                return None;
            }
            Some((name, path))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, path)| path)
}

pub fn for_server(root: &Path, server: Server) -> Option<String> {
    let path = match server {
        Server::Apache => root.join("apache/logs/error.log"),
        Server::MariaDb => {
            let ini = root.join("mysql/bin/my.ini");
            if !safe_path(&ini) {
                return None;
            }
            let data = root.join("mysql/data");
            let text = match std::fs::symlink_metadata(&ini) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(_) => return None,
                Ok(_) => read_config(&ini)?,
            };
            match crate::mariadb_update::ini::server_option(&text, "log_error")
                .filter(|s| !s.is_empty())
            {
                Some(path) if Path::new(&path).is_absolute() => PathBuf::from(path),
                Some(path) => data.join(path),
                None => data.join("mysql_error.log"),
            }
        }
        Server::Php => php_log(root)?,
        Server::Tomcat => tomcat_log(&root.join("tomcat/logs"))?,
    };
    tail(&path).map(|text| {
        format!(
            "Recent {}:\n{}",
            crate::diagnostics::sanitize(&path.display().to_string()),
            text
        )
    })
}

/// Attach explicitly selected isolated-test logs to an existing failure.
pub fn append_paths(message: &str, paths: &[PathBuf]) -> String {
    let mut result = crate::diagnostics::sanitize(message);
    for path in paths {
        if let Some(text) = tail(path) {
            result.push_str(&format!(
                "\n\nRecent {}:\n{}",
                crate::diagnostics::sanitize(&path.display().to_string()),
                text
            ));
        }
    }
    result
}

/// The isolated Tomcat rehearsal uses a standalone logs directory.
pub fn tomcat_rehearsal(logs: &Path) -> Option<String> {
    tomcat_log(logs)
        .and_then(|p| tail(&p))
        .or_else(|| tail(&logs.join("console.txt")))
}

/// Attach the excerpt to an existing failure without changing its cause.
pub fn append(message: &str, root: &Path, servers: &[Server]) -> String {
    let mut result = crate::diagnostics::sanitize(message);
    for &server in servers {
        if let Some(excerpt) = for_server(root, server) {
            result.push_str("\n\n");
            result.push_str(&excerpt);
        }
    }
    result
}

/// Attach isolated log excerpts without changing cancellation or failure classification.
pub fn append_paths_error(error: crate::MigrateError, paths: &[PathBuf]) -> crate::MigrateError {
    use crate::MigrateError;
    match error {
        MigrateError::GateBlocked(message) => {
            MigrateError::GateBlocked(append_paths(&message, paths))
        }
        MigrateError::HealthCheckFailed { http_only, message } => MigrateError::HealthCheckFailed {
            http_only,
            message: append_paths(&message, paths),
        },
        MigrateError::Other(message) => MigrateError::Other(append_paths(&message, paths)),
        other => other,
    }
}

/// Add excerpts while preserving error variants used by rollback and cancellation.
pub fn append_error(
    error: crate::MigrateError,
    root: &Path,
    servers: &[Server],
) -> crate::MigrateError {
    use crate::MigrateError;
    match error {
        MigrateError::GateBlocked(message) => {
            MigrateError::GateBlocked(append(&message, root, servers))
        }
        MigrateError::HealthCheckFailed { http_only, message } => MigrateError::HealthCheckFailed {
            http_only,
            message: append(&message, root, servers),
        },
        MigrateError::Other(message) => MigrateError::Other(append(&message, root, servers)),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp() -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("xt-failure-logs-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    #[test]
    fn bounded_tail_drops_partial_lines_and_redacts_credentials() {
        let root = temp();
        let log = root.join("error.log");
        let mut text = "x".repeat(BYTES + 20);
        text.push('\n');
        for n in 0..45 {
            text.push_str(&format!("line {n}\n"));
        }
        text.push_str("Authorization: Bearer secret-token\nAuthorization: Basic basic-secret\npassword=hidden\nhttps://user:pass@localhost\nraw-literal-unique\n");
        crate::diagnostics::register_secrets(&["raw-literal-unique".into()]);
        std::fs::write(&log, text).unwrap();
        let out = tail(&log).unwrap();
        assert!(out.len() <= BYTES);
        assert!(out.lines().count() <= LINES);
        for secret in ["secret-token", "hidden", "user:pass", "raw-literal-unique"] {
            assert!(!out.contains(secret), "{out}");
        }
        assert!(!out.contains("line 0\n"));
        assert!(out.contains("line 44"));
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn logs_select_configured_paths_and_newest_tomcat() {
        let root = temp();
        std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        std::fs::create_dir_all(root.join("mysql/data")).unwrap();
        std::fs::create_dir_all(root.join("php")).unwrap();
        std::fs::create_dir_all(root.join("tomcat/logs")).unwrap();
        std::fs::write(
            root.join("mysql/bin/my.ini"),
            "[mysqld]\nlog_error=custom.log\n",
        )
        .unwrap();
        std::fs::write(root.join("mysql/data/custom.log"), "mysql failure").unwrap();
        std::fs::write(root.join("php/php.ini"), "[PHP]\nerror_log=php.log\n").unwrap();
        std::fs::write(root.join("php/php.log"), "php failure").unwrap();
        std::fs::write(root.join("tomcat/logs/catalina.2026-01-01.log"), "old").unwrap();
        std::fs::write(root.join("tomcat/logs/catalina.2026-11-28.log"), "new").unwrap();
        std::fs::write(root.join("tomcat/logs/catalina.zzzz.log"), "bad").unwrap();
        assert!(for_server(&root, Server::MariaDb)
            .unwrap()
            .contains("mysql failure"));
        assert!(for_server(&root, Server::Php)
            .unwrap()
            .contains("php failure"));
        assert!(for_server(&root, Server::Tomcat).unwrap().contains("new"));
        std::fs::write(root.join("php/php.ini"), "[PHP]\nerror_log=syslog\n").unwrap();
        assert!(for_server(&root, Server::Php).is_none());
        assert!(for_server(&root, Server::Apache).is_none());
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn rejects_non_file_and_preserves_original_failure() {
        let root = temp();
        assert!(tail(&root).is_none());
        assert_eq!(append("original", &root, &[Server::Apache]), "original");
        assert!(matches!(
            append_error(crate::MigrateError::Cancelled, &root, &[Server::Apache]),
            crate::MigrateError::Cancelled
        ));
        assert!(matches!(
            append_error(
                crate::MigrateError::HealthCheckFailed {
                    http_only: true,
                    message: "bad".into()
                },
                &root,
                &[Server::Apache]
            ),
            crate::MigrateError::HealthCheckFailed {
                http_only: true,
                ..
            }
        ));
        let _ = std::fs::remove_dir_all(root);
    }
}
