//! The check after the move: is 1.x answering on the FTP port, and is 0.9
//! turned off? The pure logic works on a [`FileZillaCheck`] so tests use fakes;
//! only [`banner`] touches the network (loopback, connect and read a line).
use serde::Serialize;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use super::{zero_nine_off_problem, FileZillaCheck, V1Service};

/// The longest reply line that is kept.
const MAX_LINE: usize = 512;

/// A program listening on a port.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PortProgram {
    pub pid: u32,
    /// Its executable's full path, when Windows lets us read it.
    pub exe: Option<String>,
}

/// Who listens on a port.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "state", content = "programs", rename_all = "snake_case")]
pub enum PortHolder {
    /// Nothing listens.
    Nobody,
    /// The list of listening programs couldn't be read.
    Unknown,
    Programs(Vec<PortProgram>),
}

/// Something that can say what an FTP server on loopback greets with and
/// which program holds its port.
pub trait BannerProbe {
    fn banner(&self, port: u16) -> Option<String>;
    fn holder(&self, port: u16) -> PortHolder;
}

/// The real thing: [`banner`] with a 3 second limit.
pub struct TcpBanner;

impl BannerProbe for TcpBanner {
    fn banner(&self, port: u16) -> Option<String> {
        banner(port, Duration::from_secs(3))
    }

    fn holder(&self, port: u16) -> PortHolder {
        match crate::owned_process::listening_pids(port) {
            Err(_) => PortHolder::Unknown,
            Ok(pids) if pids.is_empty() => PortHolder::Nobody,
            Ok(pids) => PortHolder::Programs(
                pids.into_iter()
                    .map(|pid| PortProgram {
                        pid,
                        exe: crate::owned_process::executable_path_for_pid(pid)
                            .map(|p| p.display().to_string()),
                    })
                    .collect(),
            ),
        }
    }
}

fn file_name_of(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_owned()
}

fn is_v1_exe(path: &str) -> bool {
    file_name_of(path).eq_ignore_ascii_case("filezilla-server.exe")
}

/// How the program on the FTP port relates to FileZilla 1.x.
enum Who {
    /// A `filezilla-server.exe` holds it.
    V1(PortProgram),
    /// Every holder is identified and none is `filezilla-server.exe`.
    Other(PortProgram),
    /// Nobody could be identified (access rights, listing failed, or a race).
    Unidentified,
}

fn who(holder: &PortHolder, v1: &[V1Service]) -> Who {
    let PortHolder::Programs(programs) = holder else {
        return Who::Unidentified;
    };
    // A holder that is one of the installed 1.x services' programs is best;
    // any filezilla-server.exe still counts.
    let service_exes: Vec<String> = v1
        .iter()
        .filter_map(|s| crate::services::service_executable_lenient(&s.image_path))
        .map(|p| p.display().to_string().to_lowercase())
        .collect();
    let matching = programs.iter().find(|p| {
        p.exe
            .as_deref()
            .is_some_and(|e| service_exes.contains(&e.to_lowercase()))
    });
    if let Some(p) = matching {
        return Who::V1(p.clone());
    }
    if let Some(p) = programs
        .iter()
        .find(|p| p.exe.as_deref().is_some_and(is_v1_exe))
    {
        return Who::V1(p.clone());
    }
    if !programs.is_empty() && programs.iter().all(|p| p.exe.is_some()) {
        return Who::Other(programs[0].clone());
    }
    Who::Unidentified
}

/// The first line of an FTP server's greeting: what comes before the first
/// line break, at most 512 bytes, control characters dropped, trimmed.
pub fn parse_banner(bytes: &[u8]) -> Option<String> {
    let line = bytes
        .split(|b| *b == b'\n')
        .next()
        .unwrap_or_default()
        .iter()
        .copied()
        .take(MAX_LINE)
        .collect::<Vec<u8>>();
    let text: String = String::from_utf8_lossy(&line)
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let text = text.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Connects to `127.0.0.1` (then `::1`) on `port`, reads the first reply line
/// (up to 512 bytes, within `timeout`), sends `QUIT` and closes. `None` when
/// nothing answers or nothing is said.
pub fn banner(port: u16, timeout: Duration) -> Option<String> {
    let addrs = [
        SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
    ];
    let mut stream = addrs
        .iter()
        .find_map(|a| TcpStream::connect_timeout(a, timeout.min(Duration::from_secs(1))).ok())?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    let deadline = std::time::Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 128];
    while buf.len() < MAX_LINE && !buf.contains(&b'\n') && std::time::Instant::now() < deadline {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let _ = stream.write_all(b"QUIT\r\n");
    let _ = stream.shutdown(std::net::Shutdown::Both);
    parse_banner(&buf)
}

/// FileZilla 0.9 greets with "FileZilla Server version 0.9.41 beta".
pub fn mentions_zero_nine(banner: &str) -> bool {
    regex::Regex::new(r"\b0\.9\b").unwrap().is_match(banner)
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CheckItem {
    pub id: &'static str,
    pub label: String,
    pub ok: bool,
    pub detail: String,
    /// Only required items decide whether the move is finished.
    pub required: bool,
}

/// The after-check items, in order: settings copy, 0.9 off, 1.x running, the
/// FTP port's answer, and (informational) the 1.x settings folder.
pub fn after_check(check: &FileZillaCheck) -> Vec<CheckItem> {
    let mut items = Vec::new();

    items.push(match &check.saved_copy {
        Some(p) => CheckItem {
            id: "copy",
            label: "A copy of your FileZilla 0.9 settings is saved".into(),
            ok: true,
            detail: format!("Saved in {}.", p.display()),
            required: false,
        },
        None => CheckItem {
            id: "copy",
            label: "A copy of your FileZilla 0.9 settings is saved".into(),
            ok: false,
            detail: "No copy has been saved yet.".into(),
            required: false,
        },
    });

    let off_problem = zero_nine_off_problem(check);
    items.push(CheckItem {
        id: "off",
        label: "FileZilla 0.9 is turned off".into(),
        ok: off_problem.is_none(),
        detail: off_problem.unwrap_or_else(|| {
            if check.installed {
                "It isn't running and isn't set to start.".into()
            } else {
                "There is no FileZilla 0.9 in this XAMPP folder.".into()
            }
        }),
        required: true,
    });

    let running = check.v1_services.iter().find(|s| s.running == Some(true));
    items.push(CheckItem {
        id: "v1",
        label: "FileZilla Server 1.x is installed and running".into(),
        ok: running.is_some(),
        detail: match (running, check.v1_services.first()) {
            (Some(s), _) => format!(
                "The Windows service {} is running (start type {}{}).",
                s.name,
                s.start_type.map_or("unknown", |t| t.label()),
                s.version
                    .as_deref()
                    .map(|v| format!(", version {v}"))
                    .unwrap_or_default()
            ),
            (None, Some(s)) => format!(
                "The Windows service {} is installed but not running.",
                s.name
            ),
            (None, None) => "No FileZilla Server 1.x Windows service was found.".into(),
        },
        required: true,
    });

    let port = check.ftp_port;
    let banner = check.ftp_banner.as_deref();
    let (ok, detail) = match (banner, who(&check.ftp_holder, &check.v1_services)) {
        (Some(b), _) if mentions_zero_nine(b) => (
            false,
            format!("FTP port {port} is still answered by FileZilla 0.9. Its greeting was: {b}"),
        ),
        (_, Who::Other(p)) => (
            false,
            format!(
                "Port {port} is held by {} (PID {}), not FileZilla Server 1.x.",
                p.exe.as_deref().map_or_else(String::new, file_name_of),
                p.pid
            ),
        ),
        (None, Who::V1(p)) => (
            false,
            format!(
                "FileZilla Server 1.x (PID {}) holds port {port} but sent no greeting.",
                p.pid
            ),
        ),
        (Some(b), Who::V1(p)) => (
            true,
            format!(
                "FTP port {port} is held by FileZilla Server 1.x (PID {}) and answers. Its greeting was: {b}",
                p.pid
            ),
        ),
        (None, Who::Unidentified) => (false, format!("Nothing answered on FTP port {port}.")),
        (Some(b), Who::Unidentified) if b.to_lowercase().contains("filezilla") => (
            true,
            format!(
                "FTP port {port} answers with a FileZilla greeting that isn't 0.9's: {b}. The program holding the port couldn't be identified, so this rests on the greeting alone."
            ),
        ),
        (Some(b), Who::Unidentified) => (
            false,
            format!(
                "FTP port {port} answers, but the program holding it couldn't be identified and its greeting doesn't mention FileZilla: {b}"
            ),
        ),
    };
    items.push(CheckItem {
        id: "port",
        label: format!("FTP port {port} is answered by FileZilla 1.x"),
        ok,
        detail,
        required: true,
    });

    items.push(CheckItem {
        id: "settings",
        label: "FileZilla Server 1.x has its settings folder".into(),
        ok: check.v1_settings_dir.is_some(),
        detail: match &check.v1_settings_dir {
            Some(p) => format!("Found {}.", p.display()),
            None => "No settings folder was found under ProgramData yet.".into(),
        },
        required: false,
    });
    items
}

/// True only when every required item passed.
pub fn is_migrated(items: &[CheckItem]) -> bool {
    items.iter().filter(|i| i.required).all(|i| i.ok)
}

/// The one-line outcome shown under the list.
pub fn overall_line(check: &FileZillaCheck, items: &[CheckItem]) -> String {
    if is_migrated(items) {
        return format!(
            "FileZilla Server 1.x is answering on port {} and 0.9 is turned off.",
            check.ftp_port
        );
    }
    let missing: Vec<&str> = items
        .iter()
        .filter(|i| i.required && !i.ok)
        .map(|i| i.label.as_str())
        .collect();
    format!("Not finished yet. Still to do: {}.", missing.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component_service::StartType;
    use crate::filezilla_update::{FileZillaCheck, ServiceSummary, V1Service};
    use std::net::TcpListener;
    use std::path::PathBuf;

    fn base() -> FileZillaCheck {
        FileZillaCheck {
            xampp_root: PathBuf::from(r"D:\xampp"),
            installed: true,
            version: Some("0.9.41".into()),
            services: vec![],
            control_panel_processes: vec![],
            autostart: Some("0".into()),
            power_state: None,
            turn_off_blocked: None,
            settings: None,
            settings_error: None,
            v1_services: vec![],
            v1_settings_dir: None,
            saved_copy: None,
            ftp_port: 21,
            ftp_banner: None,
            ftp_holder: PortHolder::Unknown,
        }
    }

    fn v1(running: bool) -> V1Service {
        V1Service {
            name: "filezilla-server".into(),
            start_type: Some(StartType::Automatic),
            running: Some(running),
            image_path: r"C:\Program Files\FileZilla Server\filezilla-server.exe".into(),
            version: Some("1.12.6".into()),
        }
    }

    fn holder(exe: &str) -> PortHolder {
        PortHolder::Programs(vec![PortProgram {
            pid: 4242,
            exe: Some(exe.into()),
        }])
    }

    fn item<'a>(items: &'a [CheckItem], id: &str) -> &'a CheckItem {
        items.iter().find(|i| i.id == id).unwrap()
    }

    #[test]
    fn banner_parsing_keeps_the_first_line_only() {
        assert_eq!(
            parse_banner(b"220-FileZilla Server version 0.9.41 beta\r\n220-written by Tim\r\n"),
            Some("220-FileZilla Server version 0.9.41 beta".into())
        );
        assert_eq!(parse_banner(b""), None);
        assert_eq!(parse_banner(b"\r\n"), None);
        let long = vec![b'a'; 2000];
        assert_eq!(parse_banner(&long).unwrap().len(), 512);
        assert_eq!(
            parse_banner(b"220 hi\x00\x07there\r\n"),
            Some("220 hithere".into())
        );
    }

    #[test]
    fn zero_nine_is_recognised_in_a_banner() {
        assert!(mentions_zero_nine(
            "220-FileZilla Server version 0.9.41 beta"
        ));
        assert!(mentions_zero_nine("220 FileZilla Server 0.9"));
        assert!(!mentions_zero_nine(
            "220 Please visit https://filezilla-project.org/"
        ));
        assert!(!mentions_zero_nine("220 FileZilla Server 1.10.9"));
        assert!(!mentions_zero_nine("220 server 10.9.1"));
    }

    #[test]
    fn the_real_probe_reads_a_greeting_and_sends_quit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"220 hello there\r\n").unwrap();
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut got = [0u8; 16];
            let n = s.read(&mut got).unwrap_or(0);
            got[..n].to_vec()
        });
        assert_eq!(
            banner(port, Duration::from_secs(3)),
            Some("220 hello there".into())
        );
        assert_eq!(handle.join().unwrap(), b"QUIT\r\n");
    }

    #[test]
    fn nothing_listening_gives_no_banner() {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert_eq!(banner(port, Duration::from_millis(500)), None);
    }

    #[test]
    fn migrated_only_when_off_running_and_answering_as_1x() {
        let mut c = base();
        c.v1_services = vec![v1(true)];
        c.ftp_banner = Some("220 Please visit https://filezilla-project.org/".into());
        c.ftp_holder = holder(r"C:\Program Files\FileZilla Server\filezilla-server.exe");
        let items = after_check(&c);
        assert!(items.iter().filter(|i| i.required).all(|i| i.ok));
        assert!(item(&items, "port")
            .detail
            .contains("held by FileZilla Server 1.x (PID 4242)"));
        assert!(is_migrated(&items));
        assert!(!item(&items, "copy").ok);
        assert!(!item(&items, "settings").ok);
        assert_eq!(
            overall_line(&c, &items),
            "FileZilla Server 1.x is answering on port 21 and 0.9 is turned off."
        );
    }

    #[test]
    fn a_zero_nine_banner_or_silence_is_not_migrated() {
        let mut c = base();
        c.v1_services = vec![v1(true)];
        c.ftp_banner = Some("220-FileZilla Server version 0.9.41 beta".into());
        let items = after_check(&c);
        assert!(!item(&items, "port").ok);
        assert!(item(&items, "port")
            .detail
            .contains("still answered by FileZilla 0.9"));
        assert!(!is_migrated(&items));
        c.ftp_banner = None;
        let items = after_check(&c);
        assert!(item(&items, "port").detail.contains("Nothing answered"));
        assert!(overall_line(&c, &items).starts_with("Not finished yet."));
    }

    #[test]
    fn zero_nine_running_or_set_to_start_is_not_off() {
        let mut c = base();
        c.v1_services = vec![v1(true)];
        c.ftp_banner = Some("220 ok".into());
        c.ftp_holder = holder(r"C:\x\filezilla-server.exe");
        c.services = vec![ServiceSummary {
            name: "FileZillaServer".into(),
            start_type: Some(StartType::Disabled),
            running: Some(false),
        }];
        assert!(item(&after_check(&c), "off").ok);
        c.services[0].start_type = Some(StartType::Automatic);
        let items = after_check(&c);
        assert!(!item(&items, "off").ok);
        assert!(item(&items, "off").detail.contains("Automatic"));
        c.services[0].start_type = Some(StartType::Disabled);
        c.autostart = Some("1".into());
        assert!(!item(&after_check(&c), "off").ok);
        c.autostart = Some("0".into());
        c.control_panel_processes = vec!["FileZilla server.exe".into()];
        assert!(!item(&after_check(&c), "off").ok);
    }

    #[test]
    fn a_stopped_or_missing_1x_service_is_not_running() {
        let mut c = base();
        c.ftp_banner = Some("220 ok".into());
        assert!(item(&after_check(&c), "v1")
            .detail
            .contains("No FileZilla Server 1.x"));
        c.v1_services = vec![v1(false)];
        let items = after_check(&c);
        assert!(!item(&items, "v1").ok);
        assert!(item(&items, "v1").detail.contains("not running"));
        assert!(!is_migrated(&items));
    }

    #[test]
    fn another_program_on_the_port_is_not_1x() {
        let mut c = base();
        c.v1_services = vec![v1(true)];
        c.ftp_banner = Some("220 Microsoft FTP Service".into());
        c.ftp_holder = holder(r"C:\Windows\System32\svchost.exe");
        let items = after_check(&c);
        assert!(!item(&items, "port").ok);
        assert_eq!(
            item(&items, "port").detail,
            "Port 21 is held by svchost.exe (PID 4242), not FileZilla Server 1.x."
        );
        assert!(!is_migrated(&items));
    }

    #[test]
    fn an_unidentified_holder_needs_a_filezilla_greeting() {
        let mut c = base();
        c.v1_services = vec![v1(true)];
        c.ftp_holder = PortHolder::Unknown;
        c.ftp_banner = Some("220 FileZilla Server 1.12.6".into());
        let items = after_check(&c);
        assert!(item(&items, "port").ok);
        assert!(item(&items, "port")
            .detail
            .contains("couldn't be identified"));
        assert!(is_migrated(&items));
        c.ftp_banner = Some("220 ProFTPD Server ready".into());
        let items = after_check(&c);
        assert!(!item(&items, "port").ok);
        assert!(!is_migrated(&items));
        c.ftp_banner = None;
        assert!(!item(&after_check(&c), "port").ok);
    }

    #[test]
    fn a_zero_nine_greeting_wins_over_the_holder_check() {
        let mut c = base();
        c.v1_services = vec![v1(true)];
        c.ftp_banner = Some("220-FileZilla Server version 0.9.41 beta".into());
        c.ftp_holder = holder(r"D:\xampp\FileZillaFTP\FileZilla server.exe");
        assert!(item(&after_check(&c), "port")
            .detail
            .contains("still answered by FileZilla 0.9"));
    }
}
