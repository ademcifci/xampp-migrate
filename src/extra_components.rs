//! FileZilla Server, Mercury and Tomcat, which XAMPP bundles but XAMPP
//! Toolbox doesn't manage. Detection reads installed files only (no process,
//! network or command execution), so the current-stack view stays read-only.
//! `running` is the one exception, used by pre-flight, and it only lists.
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

/// Date the support data below was recorded from the upstream project pages
/// (FileZilla Server, Mercury/Pegasus Mail and Apache Tomcat download and
/// "which version" pages). Releases made after this date aren't known.
pub const RECORDED: &str = "2026-11-27";

const OVERRIDE_FILENAME: &str = "extra-components-support.json";
const MAX_JAR_BYTES: u64 = 64 * 1024 * 1024;
const SERVER_INFO_ENTRY: &str = "org/apache/catalina/util/ServerInfo.properties";

/// One release line of one component. The built-in table is
/// [`builtin_support`]; `extra-components-support.json` in the work folder
/// (same shape: a JSON array of these) replaces entries line by line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineSupport {
    /// `filezilla`, `mercury` or `tomcat`.
    pub component: String,
    /// FileZilla and Mercury: the major version (`0`, `1`, `4`). Tomcat: the
    /// line (`9.0`, `10.1`).
    pub line: String,
    /// Last day of security support, when one is announced.
    #[serde(default)]
    pub end_of_life: Option<NaiveDate>,
    /// The line has ended, with or without a known date.
    #[serde(default)]
    pub ended: bool,
    /// Newest release of the line known on `recorded`.
    #[serde(default)]
    pub latest_known: Option<String>,
    /// Replaces the generated sentence for an ended line.
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    pub recorded: NaiveDate,
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid built-in date")
}

/// Recorded 2026-11-27 from the FileZilla Server, Mercury (pmail.com) and
/// Apache Tomcat download and "which version" pages.
pub fn builtin_support() -> Vec<LineSupport> {
    let recorded = date(2026, 11, 27);
    let entry = |component: &str,
                 line: &str,
                 eol: Option<NaiveDate>,
                 ended: bool,
                 latest: Option<&str>,
                 note: Option<&str>,
                 url: &str| LineSupport {
        component: component.into(),
        line: line.into(),
        end_of_life: eol,
        ended,
        latest_known: latest.map(str::to_owned),
        note: note.map(str::to_owned),
        source_url: Some(url.into()),
        recorded,
    };
    let fz = "https://filezilla-project.org/download.php?type=server";
    let mercury = "https://www.pmail.com/downloads_s3.htm";
    let tomcat = "https://tomcat.apache.org/whichversion.html";
    vec![
        entry(
            "filezilla",
            "0",
            None,
            true,
            None,
            Some(
                "FileZilla Server 0.9 is no longer updated; the project moved to a rewritten 1.x \
                 line (1.12.6 as of May 2026).",
            ),
            fz,
        ),
        entry("filezilla", "1", None, false, Some("1.12.6"), None, fz),
        entry("mercury", "4", None, false, Some("4.91"), None, mercury),
        entry(
            "tomcat",
            "8.5",
            Some(date(2024, 3, 31)),
            false,
            None,
            None,
            tomcat,
        ),
        entry(
            "tomcat",
            "9.0",
            Some(date(2027, 3, 31)),
            false,
            Some("9.0.124"),
            None,
            tomcat,
        ),
        entry(
            "tomcat",
            "10.0",
            Some(date(2022, 10, 31)),
            false,
            None,
            None,
            tomcat,
        ),
        entry("tomcat", "10.1", None, false, Some("10.1.62"), None, tomcat),
        entry("tomcat", "11.0", None, false, Some("11.0.29"), None, tomcat),
    ]
}

pub fn support_override_path(work_root: &Path) -> PathBuf {
    work_root.join(OVERRIDE_FILENAME)
}

/// Why the work folder's override file can't be used, or `None` when it
/// doesn't exist or parses. The built-in table is used instead and the file
/// is left as it is.
pub fn override_problem(work_root: &Path) -> Option<String> {
    let path = support_override_path(work_root);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(override_message(&path, &e.to_string())),
    };
    match serde_json::from_str::<Vec<LineSupport>>(&text) {
        Ok(_) => None,
        Err(e) => Some(override_message(&path, &e.to_string())),
    }
}

fn override_message(path: &Path, error: &str) -> String {
    format!(
        "{} can't be read ({error}); the built-in table recorded {RECORDED} was used instead, and the file was left as it is. Fix it or move it aside.",
        path.display()
    )
}

/// Built-in table with the override file's entries replacing the built-in
/// entry for the same component and line. An unreadable override is ignored
/// (see [`override_problem`]) and never rewritten.
pub fn load_support(work_root: Option<&Path>) -> Vec<LineSupport> {
    let mut table = builtin_support();
    let overrides: Vec<LineSupport> = work_root
        .and_then(|w| std::fs::read_to_string(support_override_path(w)).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    for entry in overrides {
        match table
            .iter_mut()
            .find(|e| e.component == entry.component && e.line == entry.line)
        {
            Some(existing) => *existing = entry,
            None => table.push(entry),
        }
    }
    table
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExtraStatus {
    EndOfLife,
    Outdated,
    Current,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtraComponent {
    pub id: &'static str,
    pub name: &'static str,
    pub folder: &'static str,
    pub version: Option<String>,
    pub status: ExtraStatus,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct RunningExtra {
    pub id: &'static str,
    pub services: Vec<String>,
    pub processes: Vec<String>,
}

fn read_small(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn exe_version(path: &Path) -> Option<(u32, u32, u32)> {
    let (major, minor, patch, _) = crate::php_update::prepare::file_version(path)?;
    ((major, minor, patch) != (0, 0, 0)).then_some((
        u32::from(major),
        u32::from(minor),
        u32::from(patch),
    ))
}

/// Mercury packs its two-digit minor into the PE version's last two parts:
/// release "4.62" is stamped 4.6.2.0 (FileVersion string "4.62"). So when the
/// minor and patch are both single digits, show "{a}.{b}{c}"; the comparison
/// then reads it as minor `b*10 + c`. Anything else keeps its plain form.
fn mercury_display(a: u32, b: u32, c: u32) -> String {
    if b < 10 && c < 10 {
        format!("{a}.{b}{c}")
    } else if c == 0 {
        format!("{a}.{b}")
    } else {
        format!("{a}.{b}.{c}")
    }
}

fn parse_triplet(text: &str) -> Option<(u32, u32, u32)> {
    // Mercury is named "4.62"; ComponentVersion needs three parts.
    let padded = if text.matches('.').count() == 1 {
        format!("{text}.0")
    } else {
        text.to_owned()
    };
    let v = crate::component_version::ComponentVersion::parse(&padded)?;
    Some((v.major, v.minor, v.patch))
}

pub fn tomcat_version(folder: &Path) -> Option<String> {
    let pattern = regex::Regex::new(r"Apache Tomcat Version (\d+\.\d+\.\d+)").unwrap();
    if let Some(text) = read_small(&folder.join("RELEASE-NOTES")) {
        if let Some(c) = pattern.captures(&text) {
            return Some(c[1].to_owned());
        }
    }
    tomcat_version_from_jar(&folder.join("lib").join("catalina.jar"))
}

fn tomcat_version_from_jar(jar: &Path) -> Option<String> {
    if std::fs::metadata(jar).ok()?.len() > MAX_JAR_BYTES {
        return None;
    }
    let mut archive = zip::ZipArchive::new(std::fs::File::open(jar).ok()?).ok()?;
    let mut bytes = Vec::new();
    archive
        .by_name(SERVER_INFO_ENTRY)
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let number = regex::Regex::new(r"(?m)^\s*server\.number\s*=\s*(\d+\.\d+\.\d+)").unwrap();
    let info =
        regex::Regex::new(r"(?m)^\s*server\.info\s*=\s*Apache Tomcat/(\d+\.\d+\.\d+)").unwrap();
    number
        .captures(&text)
        .or_else(|| info.captures(&text))
        .map(|c| c[1].to_owned())
}

fn display_name(id: &str) -> &'static str {
    match id {
        "filezilla" => "FileZilla Server",
        "mercury" => "Mercury",
        _ => "Tomcat",
    }
}

fn day_text(d: NaiveDate) -> String {
    d.format("%-d %B %Y").to_string()
}

/// The table's line key for an installed version.
fn line_key(id: &str, v: (u32, u32, u32)) -> String {
    match id {
        "tomcat" => format!("{}.{}", v.0, v.1),
        _ => v.0.to_string(),
    }
}

/// Support status for a component's installed version against `table`, as of
/// `today`.
fn classify(
    id: &str,
    version: Option<&str>,
    table: &[LineSupport],
    today: NaiveDate,
) -> (ExtraStatus, String) {
    let unreadable = || {
        (
            ExtraStatus::Unknown,
            "Its version couldn't be read.".to_owned(),
        )
    };
    let Some(text) = version else {
        return unreadable();
    };
    let Some(v) = parse_triplet(text) else {
        return unreadable();
    };
    let name = display_name(id);
    if id == "tomcat" && (v.0, v.1) < (8, 5) {
        return (
            ExtraStatus::EndOfLife,
            format!(
                "Tomcat {}.{} is long past end of life and gets no security fixes.",
                v.0, v.1
            ),
        );
    }
    let key = line_key(id, v);
    let Some(entry) = table.iter().find(|e| e.component == id && e.line == key) else {
        return (
            ExtraStatus::Unknown,
            "Its support status isn't known.".into(),
        );
    };
    let ended_on = entry.end_of_life.filter(|d| today > *d);
    if entry.ended || ended_on.is_some() {
        let note = entry.note.clone().unwrap_or_else(|| match ended_on {
            Some(d) => format!(
                "{name} {key} reached end of life on {} and gets no security fixes.",
                day_text(d)
            ),
            None => format!("{name} {key} has reached end of life and gets no security fixes."),
        });
        return (ExtraStatus::EndOfLife, note);
    }
    let latest = entry.latest_known.as_deref();
    let behind = latest
        .and_then(parse_triplet)
        .is_some_and(|latest| v < latest);
    if let Some(eol) = entry.end_of_life {
        return (
            ExtraStatus::Outdated,
            format!("{name} {key}'s support ends on {}.", day_text(eol)),
        );
    }
    match (behind, latest) {
        (true, Some(latest)) => (
            ExtraStatus::Outdated,
            format!("{name} {text} is older than the current release, {latest}."),
        ),
        _ => (
            ExtraStatus::Current,
            format!("{name} {text} is a supported release line."),
        ),
    }
}

fn build(
    id: &'static str,
    name: &'static str,
    folder: &'static str,
    version: Option<String>,
    table: &[LineSupport],
    today: NaiveDate,
) -> ExtraComponent {
    let (status, note) = classify(id, version.as_deref(), table, today);
    ExtraComponent {
        id,
        name,
        folder,
        version,
        status,
        note,
    }
}

/// The components whose folder exists under `root`, in the order FileZilla,
/// Mercury, Tomcat, judged against the built-in support data only. Reads
/// files only.
pub fn detect(root: &Path) -> Vec<ExtraComponent> {
    detect_with(root, None)
}

/// [`detect`] with the work folder's `extra-components-support.json`
/// override applied (when `work_root` is given and the file is readable).
pub fn detect_with(root: &Path, work_root: Option<&Path>) -> Vec<ExtraComponent> {
    let table = load_support(work_root);
    let mut found = detect_on(root, &table, chrono::Local::now().date_naive());
    if let Some(work) = work_root {
        if !found.iter().any(|c| c.id == "tomcat") {
            if let Some(c) = interrupted_tomcat(root, work) {
                found.push(c);
            }
        }
    }
    found
}

/// Tomcat as it is while an update stopped between moving the old folder
/// aside and putting the new one in place: there's no `tomcat` folder, but an
/// open update journal for this install says where the files are.
fn interrupted_tomcat(root: &Path, work: &Path) -> Option<ExtraComponent> {
    if root.join("tomcat").is_dir() {
        return None;
    }
    let journal = crate::tomcat_update::switch::load_journal(work)
        .ok()
        .flatten()
        .filter(crate::tomcat_update::switch::SwitchJournal::is_open)?;
    if crate::safety_io::normalized(&journal.xampp_root).ok()?
        != crate::safety_io::normalized(root).ok()?
    {
        return None;
    }
    let version = [&journal.previous_dir, &journal.incoming_dir]
        .into_iter()
        .filter(|d| d.is_dir())
        .find_map(|d| tomcat_version(d))
        .unwrap_or_else(|| journal.from_version.clone());
    Some(ExtraComponent {
        id: "tomcat",
        name: "Apache Tomcat",
        folder: "tomcat",
        version: Some(version),
        status: ExtraStatus::Unknown,
        note: interrupted_note(&journal.to_version),
    })
}

/// The sentence shown for Tomcat while its update is unfinished.
pub fn interrupted_note(to_version: &str) -> String {
    format!(
        "An update to Tomcat {to_version} didn't finish; open Components, then Update Tomcat to recover it."
    )
}

fn detect_on(root: &Path, table: &[LineSupport], today: NaiveDate) -> Vec<ExtraComponent> {
    let mut found = Vec::new();
    if root.join("FileZillaFTP").is_dir() {
        let version = exe_version(&root.join("FileZillaFTP").join("FileZilla server.exe"))
            .map(|(a, b, c)| format!("{a}.{b}.{c}"));
        found.push(build(
            "filezilla",
            "FileZilla Server",
            "FileZillaFTP",
            version,
            table,
            today,
        ));
    }
    if root.join("MercuryMail").is_dir() {
        let version = exe_version(&root.join("MercuryMail").join("mercury.exe"))
            .map(|(a, b, c)| mercury_display(a, b, c));
        found.push(build(
            "mercury",
            "Mercury mail server",
            "MercuryMail",
            version,
            table,
            today,
        ));
    }
    if root.join("tomcat").is_dir() {
        found.push(build(
            "tomcat",
            "Apache Tomcat",
            "tomcat",
            tomcat_version(&root.join("tomcat")),
            table,
            today,
        ));
    }
    found
}

/// The ports Tomcat's `conf\server.xml` declares that matter for telling
/// whether it is running.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TomcatPorts {
    /// `<Server port="8005">`, the shutdown port.
    pub shutdown: Option<u16>,
    /// The first HTTP `<Connector>` that isn't commented out.
    pub http: Option<u16>,
}

pub(crate) fn strip_xml_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start + 4..].find("-->") {
            Some(end) => rest = &rest[start + 4 + end + 3..],
            // An unterminated comment hides the rest of the file.
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Reads the shutdown and first HTTP connector ports, skipping comments and
/// `port="-1"`.
pub fn parse_tomcat_ports(text: &str) -> TomcatPorts {
    let text = strip_xml_comments(text);
    let port_attr = regex::Regex::new(r#"\sport\s*=\s*"(\d+)""#).unwrap();
    let protocol_attr = regex::Regex::new(r#"\sprotocol\s*=\s*"([^"]*)""#).unwrap();
    let port_of = |tag: &str| {
        port_attr
            .captures(tag)
            .and_then(|c| c[1].parse::<u16>().ok())
    };
    let server = regex::Regex::new(r"<Server\b[^>]*>").unwrap();
    let connector = regex::Regex::new(r"<Connector\b[^>]*>").unwrap();
    let shutdown = server.find(&text).and_then(|m| port_of(m.as_str()));
    let http = connector
        .find_iter(&text)
        .filter(|m| {
            protocol_attr
                .captures(m.as_str())
                .is_none_or(|c| c[1].to_ascii_uppercase().contains("HTTP"))
        })
        .find_map(|m| port_of(m.as_str()));
    TomcatPorts { shutdown, http }
}

/// True when something accepts a TCP connection on loopback (IPv4 or IPv6)
/// within a short timeout. Connects only; nothing is sent.
pub fn port_answers(port: u16) -> bool {
    use std::net::{SocketAddr, TcpStream};
    let timeout = std::time::Duration::from_millis(300);
    [
        SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
    ]
    .iter()
    .any(|addr| TcpStream::connect_timeout(addr, timeout).is_ok())
}

/// Describe an answering port without claiming the listener belongs to Tomcat.
pub(crate) fn tomcat_port_description(port: u16) -> String {
    match crate::ports::port_holder(port) {
        Some(holder) => format!("listening on port {port} ({holder})"),
        None => format!("listening on port {port}"),
    }
}

/// The port that answers for a Tomcat in `root`: the shutdown port, else the
/// first HTTP connector port. `probe` does the connecting (injectable).
pub fn tomcat_listening_port(root: &Path, probe: &dyn Fn(u16) -> bool) -> Option<u16> {
    let text = read_small(&root.join("tomcat").join("conf").join("server.xml"))?;
    let ports = parse_tomcat_ports(&text);
    [ports.shutdown, ports.http]
        .into_iter()
        .flatten()
        .find(|p| probe(*p))
}

/// Which of the detected components are running or registered as a Windows
/// service. Lists only; errors count as none.
pub fn running(root: &Path, components: &[ExtraComponent]) -> Vec<RunningExtra> {
    let services = crate::discover::list_services_via_sc().unwrap_or_default();
    components
        .iter()
        .filter_map(|c| {
            let folder: PathBuf = root.join(c.folder);
            let service_names: Vec<String> = services
                .iter()
                .filter(|s| crate::services::service_runs_from(s, &folder))
                .map(|s| s.name.clone())
                .collect();
            let mut processes: Vec<String> = crate::services::processes_under(&folder)
                .unwrap_or_default()
                .into_iter()
                .filter(|(_, path)| !crate::services::path_mangled(path))
                .map(|(_, path)| {
                    Path::new(&path)
                        .file_name()
                        .map_or(path.clone(), |n| n.to_string_lossy().into_owned())
                })
                .collect();
            processes.sort();
            processes.dedup();
            // A Tomcat started by the Control Panel runs java.exe from the
            // Java folder, not from tomcat\; its ports give it away.
            if c.id == "tomcat" && processes.is_empty() {
                if let Some(port) = tomcat_listening_port(root, &port_answers) {
                    processes.push(tomcat_port_description(port));
                }
            }
            (!service_names.is_empty() || !processes.is_empty()).then_some(RunningExtra {
                id: c.id,
                services: service_names,
                processes,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn today() -> NaiveDate {
        date(2026, 11, 27)
    }

    fn temp_root() -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("extra-components-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn absent_folders_are_not_listed() {
        let root = temp_root();
        assert!(detect(&root).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn folder_without_exe_is_unknown() {
        let root = temp_root();
        std::fs::create_dir_all(root.join("FileZillaFTP")).unwrap();
        std::fs::create_dir_all(root.join("MercuryMail")).unwrap();
        let found = detect(&root);
        assert_eq!(
            found.iter().map(|c| c.id).collect::<Vec<_>>(),
            ["filezilla", "mercury"]
        );
        assert!(found
            .iter()
            .all(|c| c.version.is_none() && c.status == ExtraStatus::Unknown));
        assert_eq!(found[0].note, "Its version couldn't be read.");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tomcat_version_from_release_notes() {
        let root = temp_root();
        std::fs::create_dir_all(root.join("tomcat")).unwrap();
        std::fs::write(
            root.join("tomcat").join("RELEASE-NOTES"),
            "Apache Tomcat Version 8.5.96\nRelease Notes\n",
        )
        .unwrap();
        let found = detect(&root);
        assert_eq!(found[0].version.as_deref(), Some("8.5.96"));
        assert_eq!(found[0].status, ExtraStatus::EndOfLife);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tomcat_version_from_catalina_jar() {
        let root = temp_root();
        let lib = root.join("tomcat").join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let mut writer =
            zip::ZipWriter::new(std::fs::File::create(lib.join("catalina.jar")).unwrap());
        writer
            .start_file(SERVER_INFO_ENTRY, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer
            .write_all(b"server.info=Apache Tomcat/9.0.124\nserver.number=9.0.124.0\n")
            .unwrap();
        writer.finish().unwrap();
        let found = detect_on(&root, &builtin_support(), today());
        assert_eq!(found[0].version.as_deref(), Some("9.0.124"));
        assert_eq!(found[0].status, ExtraStatus::Outdated);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mercury_packed_versions_are_mapped_and_classified() {
        for (stamp, shown, status) in [
            ((4, 6, 2), "4.62", ExtraStatus::Outdated),
            ((4, 9, 1), "4.91", ExtraStatus::Current),
            ((4, 9, 2), "4.92", ExtraStatus::Current),
        ] {
            let text = mercury_display(stamp.0, stamp.1, stamp.2);
            assert_eq!(text, shown);
            assert_eq!(
                classify("mercury", Some(&text), &builtin_support(), today()).0,
                status,
                "{shown}"
            );
        }
        assert_eq!(mercury_display(4, 63, 0), "4.63");
    }

    #[test]
    fn status_table() {
        let cases = [
            ("filezilla", Some("0.9.41"), ExtraStatus::EndOfLife),
            ("filezilla", Some("1.12.6"), ExtraStatus::Current),
            ("filezilla", Some("1.10.0"), ExtraStatus::Outdated),
            ("mercury", Some("4.62"), ExtraStatus::Outdated),
            ("mercury", Some("4.91"), ExtraStatus::Current),
            ("tomcat", Some("8.5.96"), ExtraStatus::EndOfLife),
            ("tomcat", Some("9.0.124"), ExtraStatus::Outdated),
            ("tomcat", Some("11.0.29"), ExtraStatus::Current),
            ("tomcat", None, ExtraStatus::Unknown),
        ];
        for (id, version, expected) in cases {
            assert_eq!(
                classify(id, version, &builtin_support(), today()).0,
                expected,
                "{id} {version:?}"
            );
        }
    }

    #[test]
    fn override_replaces_a_line_and_damage_is_reported_not_overwritten() {
        let work = temp_root();
        let mut custom = builtin_support()
            .into_iter()
            .find(|e| e.component == "tomcat" && e.line == "9.0")
            .unwrap();
        custom.latest_known = Some("9.0.200".into());
        custom.end_of_life = None;
        std::fs::write(
            support_override_path(&work),
            serde_json::to_vec(&[custom]).unwrap(),
        )
        .unwrap();
        let table = load_support(Some(&work));
        assert_eq!(
            classify("tomcat", Some("9.0.124"), &table, today()).0,
            ExtraStatus::Outdated
        );
        assert!(classify("tomcat", Some("9.0.124"), &table, today())
            .1
            .contains("9.0.200"));
        assert_eq!(override_problem(&work), None);

        let damaged = b"{ not json";
        std::fs::write(support_override_path(&work), damaged).unwrap();
        assert!(override_problem(&work).unwrap().contains("left as it is"));
        assert_eq!(load_support(Some(&work)), builtin_support());
        assert_eq!(
            std::fs::read(support_override_path(&work)).unwrap(),
            damaged
        );
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn support_after_eol_date_flips_to_end_of_life() {
        let later = date(2027, 4, 1);
        let (status, note) = classify("tomcat", Some("9.0.124"), &builtin_support(), later);
        assert_eq!(status, ExtraStatus::EndOfLife);
        assert!(note.contains("31 March 2027"), "{note}");
        let (status, note) = classify("tomcat", Some("8.5.96"), &builtin_support(), today());
        assert_eq!(status, ExtraStatus::EndOfLife);
        assert_eq!(
            note,
            "Tomcat 8.5 reached end of life on 31 March 2024 and gets no security fixes."
        );
    }

    const STOCK_SERVER_XML: &str = r#"<?xml version="1.0"?>
<Server port="8005" shutdown="SHUTDOWN">
  <!-- <Connector port="9999" protocol="HTTP/1.1" /> -->
  <Service name="Catalina">
    <Connector port="8080" protocol="HTTP/1.1"
               connectionTimeout="20000"
               redirectPort="8443" />
    <!--
    <Connector port="8443" protocol="org.apache.coyote.http11.Http11NioProtocol" SSLEnabled="true" />
    <Connector protocol="AJP/1.3" address="::1" port="8009" redirectPort="8443" />
    -->
    <Connector port="-1" protocol="HTTP/1.1" />
  </Service>
</Server>"#;

    #[test]
    fn tomcat_ports_come_from_uncommented_tags_only() {
        assert_eq!(
            parse_tomcat_ports(STOCK_SERVER_XML),
            TomcatPorts {
                shutdown: Some(8005),
                http: Some(8080)
            }
        );
        // AJP is never the HTTP port; a disabled shutdown port is ignored.
        let text = r#"<Server port="-1"><Connector protocol="AJP/1.3" port="8009"/>
            <Connector port="8081"/></Server>"#;
        assert_eq!(
            parse_tomcat_ports(text),
            TomcatPorts {
                shutdown: None,
                http: Some(8081)
            }
        );
        assert_eq!(
            parse_tomcat_ports("<!-- <Server port=\"1\"> "),
            TomcatPorts::default()
        );
    }

    #[test]
    fn listening_port_prefers_shutdown_then_http_and_needs_the_file() {
        let root = temp_root();
        assert_eq!(tomcat_listening_port(&root, &|_| true), None);
        let conf = root.join("tomcat").join("conf");
        std::fs::create_dir_all(&conf).unwrap();
        std::fs::write(conf.join("server.xml"), STOCK_SERVER_XML).unwrap();
        assert_eq!(tomcat_listening_port(&root, &|_| true), Some(8005));
        assert_eq!(tomcat_listening_port(&root, &|p| p == 8080), Some(8080));
        assert_eq!(tomcat_listening_port(&root, &|_| false), None);
        std::fs::remove_dir_all(root).unwrap();
    }
    fn write_journal(work: &Path, root: &Path, step: &str) {
        let now = chrono::Utc::now();
        let journal = serde_json::json!({
            "xampp_root": root,
            "mode": "service",
            "from_version": "8.5.96",
            "to_version": "9.0.124",
            "from_major": 8,
            "to_major": 9,
            "line_change": true,
            "javax_conversion": false,
            "was_running": false,
            "previous_dir": root.join("tomcat-previous-8.5.96"),
            "incoming_dir": root.join("tomcat-incoming-9.0.124"),
            "auto_rollback": true,
            "step": step,
            "started_at": now,
            "updated_at": now,
        });
        std::fs::create_dir_all(work).unwrap();
        std::fs::write(
            work.join(crate::tomcat_update::switch::JOURNAL_FILE),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn open_journal_without_a_tomcat_folder_still_shows_tomcat() {
        let root = temp_root();
        let work = temp_root();
        write_journal(&work, &root, "old_moved_aside");
        // Without a work folder nothing changes.
        assert!(detect(&root).is_empty());
        let found = detect_with(&root, Some(&work));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "tomcat");
        assert_eq!(found[0].version.as_deref(), Some("8.5.96"));
        assert_eq!(found[0].status, ExtraStatus::Unknown);
        assert_eq!(
            found[0].note,
            "An update to Tomcat 9.0.124 didn't finish; open Components, then Update Tomcat to recover it."
        );
        // The version comes from the moved-aside folder when it can be read.
        let prev = root.join("tomcat-previous-8.5.96");
        std::fs::create_dir_all(&prev).unwrap();
        std::fs::write(
            prev.join("RELEASE-NOTES"),
            "Apache Tomcat Version 8.5.99
",
        )
        .unwrap();
        let found = detect_with(&root, Some(&work));
        assert_eq!(found[0].version.as_deref(), Some("8.5.99"));
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn journal_for_another_root_or_closed_does_not_show_tomcat() {
        let root = temp_root();
        let other = temp_root();
        let work = temp_root();
        write_journal(&work, &other, "old_moved_aside");
        assert!(detect_with(&root, Some(&work)).is_empty());
        write_journal(&work, &root, "rolled_back");
        assert!(detect_with(&root, Some(&work)).is_empty());
        // A present tomcat folder is judged as usual, journal or not.
        write_journal(&work, &root, "old_moved_aside");
        std::fs::create_dir_all(root.join("tomcat")).unwrap();
        let found = detect_with(&root, Some(&work));
        assert_eq!(found.len(), 1);
        assert!(!found[0].note.contains("didn't finish"));
        for d in [root, other, work] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }
}
