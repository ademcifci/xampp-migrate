//! Bounded source discovery. No log contents are read by this module.
use super::files::{self, Candidate, FileError, Roots};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

mod apache;
mod legacy;
mod mariadb;
mod runtime;
mod tomcat;

const CONFIG_BYTES: u64 = 1024 * 1024;
const CONFIG_FILES: usize = 32;
const DIRECTORY_ENTRIES: usize = 1024;
const SOURCE_FILES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerId {
    Apache,
    Mariadb,
    Tomcat,
    Mailpit,
    Mercury,
    Filezilla,
}

impl ServerId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apache => "apache",
            Self::Mariadb => "mariadb",
            Self::Tomcat => "tomcat",
            Self::Mailpit => "mailpit",
            Self::Mercury => "mercury",
            Self::Filezilla => "filezilla",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceId {
    ApacheError,
    ApacheAccess,
    PhpError,
    MariadbError,
    TomcatCatalina,
    TomcatLocalhost,
    Mailpit,
    Mercury,
    Filezilla,
    Toolbox,
}

impl SourceId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApacheError => "apache-error",
            Self::ApacheAccess => "apache-access",
            Self::PhpError => "php-error",
            Self::MariadbError => "mariadb-error",
            Self::TomcatCatalina => "tomcat-catalina",
            Self::TomcatLocalhost => "tomcat-localhost",
            Self::Mailpit => "mailpit",
            Self::Mercury => "mercury",
            Self::Filezilla => "filezilla",
            Self::Toolbox => "toolbox",
        }
    }
    pub const ALL: [Self; 10] = [
        Self::ApacheError,
        Self::ApacheAccess,
        Self::PhpError,
        Self::MariadbError,
        Self::TomcatCatalina,
        Self::TomcatLocalhost,
        Self::Mailpit,
        Self::Mercury,
        Self::Filezilla,
        Self::Toolbox,
    ];

    /// PHP shares the Apache row, while remaining an independently selected source.
    pub fn server_id(self) -> Option<&'static str> {
        match self {
            Self::ApacheError | Self::ApacheAccess | Self::PhpError => {
                Some(crate::modules::MODULES[0].id)
            }
            Self::MariadbError => Some(crate::modules::MODULES[1].id),
            Self::TomcatCatalina | Self::TomcatLocalhost => Some(crate::modules::MODULES[2].id),
            Self::Mailpit => Some(crate::modules::MODULES[3].id),
            Self::Mercury => Some(crate::modules::MODULES[4].id),
            Self::Filezilla => Some(crate::modules::MODULES[5].id),
            Self::Toolbox => None,
        }
    }

    pub fn included_by_default(self) -> bool {
        self != Self::ApacheAccess
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Available,
    Missing,
    Disabled,
    Unreadable,
    Unresolved,
    ApprovalRequired,
    Unsupported,
}

impl From<FileError> for Status {
    fn from(error: FileError) -> Self {
        match error {
            FileError::Missing => Self::Missing,
            FileError::Unreadable => Self::Unreadable,
            FileError::UnsafePath | FileError::Unsupported => Self::Unsupported,
            FileError::Changed | FileError::HandleLimit => Self::Unresolved,
            FileError::ApprovalRequired => Self::ApprovalRequired,
        }
    }
}

/// Public labels are redacted; the validated candidate stays in Rust. Later IPC
/// commands select a catalog entry, never a client-supplied filesystem path.
#[derive(Debug, Serialize)]
pub struct SourceFile {
    pub path_label: String,
    pub status: Status,
    #[serde(skip)]
    pub candidate: Option<Candidate>,
    #[serde(skip)]
    pub(super) discovered_path: PathBuf,
}

#[derive(Debug, Serialize)]
pub struct Source {
    pub id: SourceId,
    pub server_id: Option<&'static str>,
    pub included_by_default: bool,
    pub status: Status,
    pub files: Vec<SourceFile>,
    pub notes: Vec<String>,
    pub partial: bool,
}

impl Source {
    fn new(id: SourceId) -> Self {
        Self {
            id,
            server_id: id.server_id(),
            included_by_default: id.included_by_default(),
            status: Status::Unresolved,
            files: Vec::new(),
            notes: Vec::new(),
            partial: false,
        }
    }

    fn note(&mut self, status: Status, message: &str) {
        self.status = status;
        self.notes.push(crate::diagnostics::sanitize(message));
    }

    fn uncertain(&mut self, message: &str) {
        self.partial = true;
        if self.files.is_empty() {
            self.status = Status::Unresolved;
        }
        let note = crate::diagnostics::sanitize(message);
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    fn add(&mut self, roots: &Roots, path: &Path) {
        if self.files.len() >= SOURCE_FILES {
            self.uncertain("Source file discovery limit reached");
            return;
        }
        let (candidate, status) = match Candidate::inspect(path) {
            Ok(candidate) => {
                let status = match roots.authorize(&candidate) {
                    Ok(authorized) => match authorized.open() {
                        Ok(_) => Status::Available,
                        Err(error) => error.into(),
                    },
                    Err(error) => error.into(),
                };
                (Some(candidate), status)
            }
            Err(error) => (None, error.into()),
        };
        let label = candidate.as_ref().map_or(path, Candidate::path);
        let path_label = crate::diagnostics::sanitize(&label.display().to_string())
            .chars()
            .filter(|c| !c.is_control())
            .take(2048)
            .collect();
        if !self.files.iter().any(|file| {
            file.discovered_path == path
                || file
                    .candidate
                    .as_ref()
                    .zip(candidate.as_ref())
                    .is_some_and(|(a, b)| a.path() == b.path() || a.identity() == b.identity())
        }) {
            self.files.push(SourceFile {
                path_label,
                status,
                candidate,
                discovered_path: path.to_owned(),
            });
        }
        // A readable generation stays useful even if another generation failed.
        self.status = if self
            .files
            .iter()
            .any(|file| file.status == Status::Available)
        {
            Status::Available
        } else {
            status
        };
    }
}

#[derive(Debug, thiserror::Error)]
enum ConfigError {
    #[error(transparent)]
    File(#[from] FileError),
    #[error("Configuration discovery limit reached")]
    Limit,
}

impl ConfigError {
    fn status(&self) -> Status {
        match self {
            Self::File(error) => (*error).into(),
            Self::Limit => Status::Unresolved,
        }
    }
}

#[derive(Default)]
struct ConfigBudget {
    files: usize,
}

impl ConfigBudget {
    /// External configuration includes are never approved as log files.
    fn read(&mut self, roots: &Roots, path: &Path) -> Result<String, ConfigError> {
        if self.files == CONFIG_FILES {
            return Err(ConfigError::Limit);
        }
        self.files += 1;
        let candidate = Candidate::inspect(path)?;
        if !candidate.path().starts_with(roots.install()) {
            return Err(FileError::ApprovalRequired.into());
        }
        let file = roots.authorize(&candidate)?.open()?;
        if file.metadata().map_err(|_| FileError::Unreadable)?.len() > CONFIG_BYTES {
            return Err(ConfigError::Limit);
        }
        let mut bytes = Vec::new();
        file.take(CONFIG_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| FileError::Unreadable)?;
        if bytes.len() as u64 > CONFIG_BYTES {
            return Err(ConfigError::Limit);
        }
        if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
            if bytes.len() % 2 != 0 {
                return Err(FileError::Unsupported.into());
            }
            let little_endian = bytes[0] == 0xff;
            let units: Vec<u16> = bytes[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| {
                    if little_endian {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        u16::from_be_bytes([pair[0], pair[1]])
                    }
                })
                .collect();
            return String::from_utf16(&units).map_err(|_| FileError::Unsupported.into());
        }
        Ok(crate::error::TextEncoding::decode(
            bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes),
        )
        .0)
    }
}

/// Discover configured destinations without starting servers or querying databases.
pub fn discover(roots: &Roots) -> Vec<Source> {
    let services = crate::discover::list_services_via_scm_bounded(4096);
    discover_with_services(roots, services.as_deref().map_err(|_| ()))
}

fn discover_with_services(
    roots: &Roots,
    services: Result<&[crate::discover::ServiceInfo], ()>,
) -> Vec<Source> {
    let mut budget = ConfigBudget::default();
    // Keep room for the other sources before traversing Apache's include tree.
    let mut sources: Vec<_> = SourceId::ALL
        .into_iter()
        .map(|id| {
            let mut source = Source::new(id);
            match id {
                SourceId::PhpError => php(roots, &mut budget, &mut source),
                SourceId::MariadbError => {
                    runtime::mariadb(roots, &mut budget, &mut source, services)
                }
                SourceId::TomcatCatalina | SourceId::TomcatLocalhost => {
                    runtime::tomcat(roots, &mut budget, &mut source, services)
                }
                SourceId::Mailpit => source.add(
                    roots,
                    &crate::mailpit_update::layout::log_path(roots.install()),
                ),
                SourceId::Toolbox => toolbox(roots, &mut source),
                SourceId::Mercury => legacy::mercury(roots, &mut budget, &mut source),
                SourceId::Filezilla => legacy::filezilla(roots, &mut budget, &mut source),
                SourceId::ApacheError | SourceId::ApacheAccess => {}
            }
            source
        })
        .collect();
    let [error, access] = runtime::apache(roots, &mut budget, services);
    sources[0] = error;
    sources[1] = access;
    sources
}

fn literal_path(value: &str, base: Option<&Path>) -> Result<PathBuf, &'static str> {
    use std::path::Component;
    if value.is_empty() || value.contains(['$', '%']) || value.chars().any(char::is_control) {
        return Err("The configured path is empty, dynamic or contains control characters");
    }
    let path = Path::new(value);
    let joined = if path.is_absolute() {
        path.to_owned()
    } else {
        if path.has_root()
            || path
                .components()
                .any(|part| matches!(part, Component::Prefix(_)))
        {
            return Err("A drive-relative path has no proven runtime drive");
        }
        base.ok_or("A relative path has no proven runtime base")?
            .join(path)
    };
    let mut resolved = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return Err("The configured path escapes its drive root");
                }
            }
            part => resolved.push(part.as_os_str()),
        }
    }
    Ok(resolved)
}

fn php(roots: &Roots, budget: &mut ConfigBudget, source: &mut Source) {
    let text = match budget.read(roots, &roots.install().join("php/php.ini")) {
        Ok(text) => text,
        Err(error) => {
            source.note(error.status(), &error.to_string());
            return;
        }
    };
    let mut section = String::new();
    let mut error_log = None;
    let mut log_errors = None;
    let mut override_found = false;
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with([';', '#']))
    {
        if let Some(rest) = line.strip_prefix('[') {
            let Some((name, _)) = rest.split_once(']') else {
                source.note(Status::Unresolved, "The PHP INI section cannot be resolved");
                return;
            };
            section = name.trim().to_ascii_lowercase();
            continue;
        }
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !key.eq_ignore_ascii_case("error_log") && !key.eq_ignore_ascii_case("log_errors") {
            continue;
        }
        if section
            .split_once('=')
            .is_some_and(|(kind, _)| matches!(kind.trim(), "path" | "host"))
        {
            override_found = true;
            continue;
        }
        // Ordinary INI sections group directives; only PATH/HOST are per-site.
        let Some(value) = ini_value(raw) else {
            source.note(
                Status::Unresolved,
                "The PHP logging directive cannot be parsed",
            );
            return;
        };
        if key.eq_ignore_ascii_case("error_log") {
            error_log = Some(value);
        } else {
            log_errors = Some(value);
        }
    }
    if override_found {
        source.note(
            Status::Unresolved,
            "Per-site PHP logging settings require runtime resolution",
        );
        return;
    }
    if log_errors.as_deref().is_some_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no" | "none" | ""
        )
    }) {
        source.note(Status::Disabled, "PHP log_errors is disabled");
        return;
    }
    let Some(value) = error_log.filter(|value| !value.is_empty()) else {
        source.note(
            Status::Unresolved,
            "PHP has no explicit error_log file destination",
        );
        return;
    };
    if value.eq_ignore_ascii_case("syslog") {
        source.note(
            Status::Unsupported,
            "PHP syslog output is outside the file viewer",
        );
    } else if value.contains(['$', '%']) || !Path::new(&value).is_absolute() {
        source.note(
            Status::Unresolved,
            "PHP error_log is relative or environment-dependent; no runtime base is assumed",
        );
    } else {
        source.add(roots, Path::new(&value));
        source.notes.push(
            "Configured PHP destination; runtime and per-site overrides are not verified".into(),
        );
    }
}

fn ini_value(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.starts_with(['"', '\'']) {
        let quote = raw.chars().next()?;
        let end = raw[1..].find(quote)? + 1;
        let rest = raw[end + 1..].trim();
        if !rest.is_empty() && !rest.starts_with(';') {
            return None;
        }
        Some(raw[1..end].to_owned())
    } else {
        Some(raw.split(';').next()?.trim().to_owned())
    }
}

fn toolbox(roots: &Roots, source: &mut Source) {
    let (entries, capped) =
        match files::directory_entries(&roots.work().join("logs"), DIRECTORY_ENTRIES) {
            Ok(entries) => entries,
            Err(error) => {
                source.note(error.into(), &error.to_string());
                return;
            }
        };
    let mut paths: Vec<PathBuf> = entries
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(crate::diagnostics::is_session_log_name)
        })
        .collect();
    paths.sort_by(|a, b| {
        let a = a
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let b = b
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let (a, a_rotation) = a.split_once(".jsonl").unwrap_or((a, ""));
        let (b, b_rotation) = b.split_once(".jsonl").unwrap_or((b, ""));
        b.cmp(a).then_with(|| a_rotation.cmp(b_rotation))
    });
    let files_capped = paths.len() > SOURCE_FILES;
    for path in paths.into_iter().take(SOURCE_FILES) {
        source.add(roots, &path);
    }
    if source.files.is_empty() {
        source.status = Status::Missing;
    }
    if capped || files_capped {
        source.uncertain("Discovery limit reached; older session logs may be omitted");
    }
}

#[cfg(all(test, windows))]
mod tests;
