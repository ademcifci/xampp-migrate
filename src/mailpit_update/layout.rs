//! Where Mailpit's files go and what is written there: paths, the program's
//! arguments, `mailpit.json`, and the two `.bat` files
//! (docs/SERVERS_AND_MAILPIT_PLAN.md §2.3).
//!
//! The arguments are always the same ones, whichever way Mailpit is started
//! (the app, the task, the `.bat`). Mailpit's own defaults listen on every
//! interface and look for new releases on GitHub, so both are always
//! overridden, and nothing here ever lets Mailpit relay, forward or deliver
//! mail.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

pub const DIR_NAME: &str = "mailpit";
pub const EXE_NAME: &str = "mailpit.exe";
pub const JSON_NAME: &str = "mailpit.json";
pub const START_BAT: &str = "mailpit_start.bat";
pub const STOP_BAT: &str = "mailpit_stop.bat";
pub const INCOMING_PREFIX: &str = "mailpit-incoming-";
pub const PREVIOUS_PREFIX: &str = "mailpit-previous-";
pub const FAILED_PREFIX: &str = "mailpit-failed-";
/// The id this module has in `<work>\modules\`.
pub const MODULE_ID: &str = "mailpit";
/// Mailpit before 1.34.0 has a known crash advisory (GHSA-v887-64wg-qqc9).
pub const MIN_VERSION: (u32, u32, u32) = (1, 34, 0);
/// Messages kept (`--max`).
pub const MAX_MESSAGES: u32 = 500;
pub const DEFAULT_SMTP_PORT: u16 = 25;
pub const DEFAULT_HTTP_PORT: u16 = 8025;
pub const SCHEMA: u32 = 1;

/// The two ports Mailpit listens on, always on 127.0.0.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ports {
    pub smtp: u16,
    pub http: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            smtp: DEFAULT_SMTP_PORT,
            http: DEFAULT_HTTP_PORT,
        }
    }
}

impl Ports {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

pub fn dir(root: &Path) -> PathBuf {
    root.join(DIR_NAME)
}
pub fn exe(root: &Path) -> PathBuf {
    dir(root).join(EXE_NAME)
}
pub fn json_path(root: &Path) -> PathBuf {
    dir(root).join(JSON_NAME)
}
pub fn data_dir(root: &Path) -> PathBuf {
    dir(root).join("data")
}
pub fn db_path(root: &Path) -> PathBuf {
    data_dir(root).join("mailpit.db")
}
pub fn logs_dir(root: &Path) -> PathBuf {
    dir(root).join("logs")
}
pub fn log_path(root: &Path) -> PathBuf {
    logs_dir(root).join("mailpit.log")
}
pub fn incoming_dir(root: &Path, version: &str) -> PathBuf {
    root.join(format!("{INCOMING_PREFIX}{version}"))
}
pub fn start_bat_path(root: &Path) -> PathBuf {
    root.join(START_BAT)
}
pub fn stop_bat_path(root: &Path) -> PathBuf {
    root.join(STOP_BAT)
}

/// `1.34.0` from `v1.34.0` (what `/api/v1/info` reports) or `1.34.0`.
pub fn normalize_version(text: &str) -> String {
    text.trim().trim_start_matches(['v', 'V']).trim().to_owned()
}

/// The arguments for a Mailpit that keeps its mail in `database` and logs to
/// `log_file`. Loopback only, no version check, at most [`MAX_MESSAGES`]
/// messages. Never a relay, a forward or POP3 option.
pub fn build_args(ports: Ports, database: &Path, log_file: &Path) -> Vec<String> {
    vec![
        "--smtp".into(),
        format!("127.0.0.1:{}", ports.smtp),
        "--listen".into(),
        format!("127.0.0.1:{}", ports.http),
        "--database".into(),
        database.display().to_string(),
        "--log-file".into(),
        log_file.display().to_string(),
        "--disable-version-check".into(),
        "--max".into(),
        MAX_MESSAGES.to_string(),
    ]
}

/// The arguments for this install's Mailpit.
pub fn install_args(root: &Path, ports: Ports) -> Vec<String> {
    build_args(ports, &db_path(root), &log_path(root))
}

/// One argument as a command line shows it: quoted when it holds a space or one of `& | < >`.
pub fn quote_arg(arg: &str) -> String {
    if arg.is_empty() || arg.contains([' ', '\t', '&', '|', '<', '>']) {
        format!("\"{arg}\"")
    } else {
        arg.to_owned()
    }
}

/// The arguments as one command line (for the task and the `.bat`).
pub fn args_line(args: &[String]) -> String {
    args.iter()
        .map(|a| quote_arg(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Characters that would change what a batch file does if they were in the
/// XAMPP folder's path.
const BAT_UNSAFE: [char; 5] = ['%', '^', '!', '\'', '"'];

/// Refuses an install folder whose path the `.bat` files can't hold safely.
pub fn check_bat_safe(root: &Path) -> Result<()> {
    let text = root.to_string_lossy();
    if let Some(c) = text.chars().find(|c| BAT_UNSAFE.contains(c)) {
        return Err(MigrateError::GateBlocked(format!(
            "the XAMPP folder's path ({text}) has a \"{c}\" in it, which the Mailpit start and stop scripts \
             can't hold safely; nothing was changed. Move XAMPP to a folder without it"
        )));
    }
    Ok(())
}

fn crlf(lines: &[String]) -> Vec<u8> {
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out.into_bytes()
}

/// `mailpit_start.bat`, with the same arguments as the app and the task.
pub fn start_bat(root: &Path, ports: Ports) -> Vec<u8> {
    start_bat_for(root, &install_args(root, ports))
}

/// The start script for these exact arguments (an update compares what an
/// earlier release's arguments would have produced).
pub fn start_bat_for(root: &Path, args: &[String]) -> Vec<u8> {
    crlf(&[
        "@echo off".into(),
        "cd /D %~dp0".into(),
        "echo Mailpit is starting ...".into(),
        format!(
            "start \"\" /B \"{}\" {}",
            exe(root).display(),
            args_line(args)
        ),
        "exit".into(),
    ])
}

/// `mailpit_stop.bat`: ends only the Mailpit whose program is this install's
/// `mailpit\mailpit.exe`, never another program with the same name.
pub fn stop_bat(root: &Path) -> Vec<u8> {
    crlf(&[
        "@echo off".into(),
        "cd /D %~dp0".into(),
        "echo Mailpit is stopping ...".into(),
        format!(
            "powershell -NoProfile -NonInteractive -Command \"Get-Process -Name mailpit -ErrorAction \
             SilentlyContinue | Where-Object {{ $_.Path -eq '{}' }} | Stop-Process -Force\"",
            exe(root).display()
        ),
        "exit".into(),
    ])
}

/// What `mailpit.json` records. The app and a later session recognise this
/// Mailpit by it, and Remove deletes only what it lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailpitJson {
    pub schema: u32,
    pub version: String,
    /// SHA-256 of the release zip it came from.
    pub sha256: String,
    /// SHA-256 of `mailpit.exe`.
    pub exe_sha256: String,
    pub args: Vec<String>,
    pub smtp_port: u16,
    pub http_port: u16,
    /// The scheduled task's name, when this app registered one.
    pub task_name: Option<String>,
    /// Setup turned Mercury off (switch back turns it on again).
    pub mercury_turned_off_by_setup: bool,
    pub mercury_was_running: bool,
    /// Files in `mailpit\` the app wrote (names relative to it).
    pub files: Vec<String>,
    /// Files in the XAMPP folder the app wrote (the two `.bat` files).
    pub root_files: Vec<String>,
    pub installed_at: String,
}

impl MailpitJson {
    pub fn ports(&self) -> Ports {
        Ports {
            smtp: self.smtp_port,
            http: self.http_port,
        }
    }
}

/// Missing is `None`; present but unreadable is an error, never "no Mailpit".
pub fn load_json(root: &Path) -> Result<Option<MailpitJson>> {
    let path = json_path(root);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
            MigrateError::GateBlocked(format!(
                "{} is damaged ({e}); it was left as it is. Fix it or move it aside",
                path.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(MigrateError::io_at(&path, &e)),
    }
}

pub fn save_json(root: &Path, json: &MailpitJson) -> Result<()> {
    crate::safety_io::atomic_write(&json_path(root), &serde_json::to_vec_pretty(json)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from(r"D:\my xampp")
    }

    #[test]
    fn arguments_are_loopback_only_with_no_version_check_and_never_relay() {
        let args = install_args(&root(), Ports::default());
        assert_eq!(
            args,
            vec![
                "--smtp",
                "127.0.0.1:25",
                "--listen",
                "127.0.0.1:8025",
                "--database",
                r"D:\my xampp\mailpit\data\mailpit.db",
                "--log-file",
                r"D:\my xampp\mailpit\logs\mailpit.log",
                "--disable-version-check",
                "--max",
                "500",
            ]
        );
        let joined = args.join(" ");
        for banned in ["relay", "forward", "pop3", "0.0.0.0", "[::"] {
            assert!(!joined.contains(banned), "{banned} in {joined}");
        }
        // Only the two listen addresses, both loopback.
        for (i, a) in args.iter().enumerate() {
            if a == "--smtp" || a == "--listen" {
                assert!(args[i + 1].starts_with("127.0.0.1:"));
            }
        }
    }

    #[test]
    fn other_ports_stay_on_loopback() {
        let args = build_args(
            Ports {
                smtp: 1025,
                http: 18025,
            },
            Path::new("a.db"),
            Path::new("a.log"),
        );
        assert_eq!(args[1], "127.0.0.1:1025");
        assert_eq!(args[3], "127.0.0.1:18025");
        assert!(args.contains(&"--disable-version-check".to_owned()));
    }

    #[test]
    fn the_command_line_quotes_only_arguments_with_spaces() {
        let line = args_line(&install_args(&root(), Ports::default()));
        assert!(line.starts_with("--smtp 127.0.0.1:25 --listen 127.0.0.1:8025 --database "));
        assert!(line.contains("\"D:\\my xampp\\mailpit\\data\\mailpit.db\""));
        assert!(line.ends_with("--disable-version-check --max 500"));
    }

    #[test]
    fn the_bat_files_hold_the_same_arguments_and_the_exact_program() {
        let start = String::from_utf8(start_bat(&root(), Ports::default())).unwrap();
        assert!(start.contains("\r\n"));
        assert!(!start.replace("\r\n", "").contains('\n'));
        assert!(start.contains(&args_line(&install_args(&root(), Ports::default()))));
        assert!(start.contains("start \"\" /B \"D:\\my xampp\\mailpit\\mailpit.exe\""));
        let stop = String::from_utf8(stop_bat(&root())).unwrap();
        assert!(stop.contains("$_.Path -eq 'D:\\my xampp\\mailpit\\mailpit.exe'"));
        assert!(!stop.to_lowercase().contains("taskkill"));
    }

    #[test]
    fn a_root_with_an_ampersand_is_quoted_in_the_start_bat() {
        let bat =
            String::from_utf8(start_bat(Path::new(r"D:\R&D\xampp"), Ports::default())).unwrap();
        assert!(
            bat.contains(r#""D:\R&D\xampp\mailpit\data\mailpit.db""#),
            "{bat}"
        );
    }

    #[test]
    fn a_folder_the_bat_files_cant_hold_is_refused() {
        assert!(check_bat_safe(Path::new(r"D:\xampp")).is_ok());
        assert!(check_bat_safe(Path::new(r"D:\R&D\xampp")).is_ok());
        for bad in [r"D:\50%\xampp", r"D:\a^b", r"D:\it's", r"D:\hi!"] {
            let e = check_bat_safe(Path::new(bad)).unwrap_err().to_string();
            assert!(e.contains("start and stop scripts"), "{e}");
        }
    }

    #[test]
    fn version_names_are_normalised() {
        assert_eq!(normalize_version("v1.34.0"), "1.34.0");
        assert_eq!(normalize_version(" 1.34.0 "), "1.34.0");
    }

    #[test]
    fn mailpit_json_round_trips_and_a_damaged_one_is_an_error() {
        let base = std::env::temp_dir().join(format!("xt-mp-json-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(dir(&base)).unwrap();
        assert_eq!(load_json(&base).unwrap(), None);
        let json = MailpitJson {
            schema: SCHEMA,
            version: "1.34.0".into(),
            sha256: "a".repeat(64),
            exe_sha256: "b".repeat(64),
            args: install_args(&base, Ports::default()),
            smtp_port: 25,
            http_port: 8025,
            task_name: None,
            mercury_turned_off_by_setup: true,
            mercury_was_running: false,
            files: vec![EXE_NAME.into()],
            root_files: vec![START_BAT.into()],
            installed_at: "now".into(),
        };
        save_json(&base, &json).unwrap();
        assert_eq!(load_json(&base).unwrap(), Some(json));
        std::fs::write(json_path(&base), b"{ nope").unwrap();
        assert!(load_json(&base)
            .unwrap_err()
            .to_string()
            .contains("damaged"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
