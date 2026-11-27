//! FileZilla Server, Mercury and Tomcat, which XAMPP bundles but XAMPP
//! Toolbox doesn't manage. Detection reads installed files only (no process,
//! network or command execution), so the current-stack view stays read-only.
//! `running` is the one exception, used by pre-flight, and it only lists.
use serde::Serialize;
use std::{
    io::Read,
    path::{Path, PathBuf},
};

/// Date the support data below was recorded from the upstream project pages
/// (FileZilla Server, Mercury/Pegasus Mail and Apache Tomcat download and
/// "which version" pages). Releases made after this date aren't known.
pub const RECORDED: &str = "2026-11-27";

const FILEZILLA_CURRENT: (u32, u32, u32) = (1, 12, 6);
const MERCURY_CURRENT: (u32, u32, u32) = (4, 91, 0);
const MAX_JAR_BYTES: u64 = 64 * 1024 * 1024;
const SERVER_INFO_ENTRY: &str = "org/apache/catalina/util/ServerInfo.properties";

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

fn tomcat_version(folder: &Path) -> Option<String> {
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

/// Support status for a component's installed version, from the built-in
/// data recorded on [`RECORDED`].
fn classify(id: &str, version: Option<&str>) -> (ExtraStatus, String) {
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
    match id {
        "filezilla" if v.0 == 0 => (
            ExtraStatus::EndOfLife,
            "FileZilla Server 0.9 is no longer updated; the project moved to a rewritten 1.x \
             line (1.12.6 as of May 2026)."
                .into(),
        ),
        "filezilla" if v >= FILEZILLA_CURRENT => (
            ExtraStatus::Current,
            format!("FileZilla Server {text} is the current release or newer."),
        ),
        "filezilla" => (
            ExtraStatus::Outdated,
            format!("FileZilla Server {text} is older than 1.12.6."),
        ),
        "mercury" if v >= MERCURY_CURRENT => (
            ExtraStatus::Current,
            format!("Mercury {text} is the current release or newer."),
        ),
        "mercury" => (
            ExtraStatus::Outdated,
            format!("Mercury {text} is older than the current release, 4.91."),
        ),
        "tomcat" if (v.0, v.1) <= (8, 5) => (
            ExtraStatus::EndOfLife,
            "Tomcat 8.5 reached end of life on 31 March 2024 and gets no security fixes.".into(),
        ),
        "tomcat" if (v.0, v.1) == (9, 0) => (
            ExtraStatus::Outdated,
            "Tomcat 9.0's support ends on 31 March 2027.".into(),
        ),
        "tomcat" if (v.0, v.1) == (10, 0) => (
            ExtraStatus::EndOfLife,
            "Tomcat 10.0 reached end of life in October 2022 and gets no security fixes.".into(),
        ),
        "tomcat" => (
            ExtraStatus::Current,
            format!("Tomcat {}.{} is a supported release line.", v.0, v.1),
        ),
        _ => (
            ExtraStatus::Unknown,
            "Its support status isn't known.".into(),
        ),
    }
}

fn build(
    id: &'static str,
    name: &'static str,
    folder: &'static str,
    version: Option<String>,
) -> ExtraComponent {
    let (status, note) = classify(id, version.as_deref());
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
/// Mercury, Tomcat. Reads files only.
pub fn detect(root: &Path) -> Vec<ExtraComponent> {
    let mut found = Vec::new();
    if root.join("FileZillaFTP").is_dir() {
        let version = exe_version(&root.join("FileZillaFTP").join("FileZilla server.exe"))
            .map(|(a, b, c)| format!("{a}.{b}.{c}"));
        found.push(build(
            "filezilla",
            "FileZilla Server",
            "FileZillaFTP",
            version,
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
        ));
    }
    if root.join("tomcat").is_dir() {
        found.push(build(
            "tomcat",
            "Apache Tomcat",
            "tomcat",
            tomcat_version(&root.join("tomcat")),
        ));
    }
    found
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
        let found = detect(&root);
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
            assert_eq!(classify("mercury", Some(&text)).0, status, "{shown}");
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
            assert_eq!(classify(id, version).0, expected, "{id} {version:?}");
        }
    }
}
