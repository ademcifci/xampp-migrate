//! The read-only MariaDB check (plan §4.1 page 1). It runs `mysqld --version`,
//! lists Windows services and reads files: `my.ini`, the data folder's file
//! names and sizes, and backup manifests. It never connects to the database,
//! so table counts come from files, not `information_schema`.
use super::support::{self, SupportStatus, TargetLine};
use super::{parse_banner, ServerBanner};
use crate::discover::ServiceInfo;
use crate::error::Result;
use crate::phpmyadmin_update::inventory::{Finding, Level};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use std::path::{Path, PathBuf};

const MYSQLD_EXE: &str = "mysql\\bin\\mysqld.exe";

/// Margin on top of the data folder's size, since the switch copies it.
const FREE_SPACE_MARGIN: u64 = 1 << 30;

#[derive(Serialize)]
pub struct ServiceSummary {
    pub name: String,
    pub state: String,
    /// The service passes `--defaults-file` naming this install's `my.ini`.
    pub uses_install_my_ini: bool,
}

#[derive(Serialize, Default)]
pub struct DataSummary {
    pub path: PathBuf,
    pub bytes: u64,
    pub free_bytes: Option<u64>,
    /// Folders in the data folder, without MariaDB's own schemas.
    pub databases: usize,
    pub innodb_tables: usize,
    pub myisam_tables: usize,
    pub aria_tables: usize,
    /// MyISAM and Aria data and index files: what `mariabackup` copies under
    /// its brief write lock while preparing.
    pub non_innodb_bytes: u64,
}

#[derive(Serialize)]
pub struct ExtraItem {
    pub name: String,
    pub bytes: u64,
}

#[derive(Serialize)]
pub struct BackupSummary {
    pub path: PathBuf,
    pub created_at: DateTime<Utc>,
    pub complete: bool,
    pub databases: usize,
}

#[derive(Serialize)]
pub struct CheckReport {
    pub xampp_root: PathBuf,
    pub banner: Option<String>,
    pub installed_version: Option<String>,
    pub support: Option<SupportStatus>,
    pub support_recorded: NaiveDate,
    pub targets: Vec<TargetLine>,
    pub service: Option<ServiceSummary>,
    pub my_ini: PathBuf,
    pub port: Option<u16>,
    pub data: Option<DataSummary>,
    /// Items only in this install's `mysql` folder, carried over by a switch.
    pub extra_items: Vec<ExtraItem>,
    /// `mysql-previous-*`, `mysql-incoming-*` and `mysql-failed-*` folders.
    pub leftovers: Vec<String>,
    /// `.ibd` files sharing a tablespace ID (`tablespaces.rs`).
    pub tablespace_clashes: Vec<super::tablespaces::Clash>,
    pub latest_backup: Option<BackupSummary>,
    pub update_supported: bool,
    pub findings: Vec<Finding>,
}

pub fn check(xampp_root: Option<&Path>, work_root: &Path) -> Result<CheckReport> {
    let root = crate::php_update::inventory::resolve_xampp_root(xampp_root)?;
    crate::safety_io::separate(&root, work_root)?;
    let banner = super::read_banner(&root);
    let services = crate::discover::list_services_via_sc().ok();
    Ok(inspect(
        &root,
        work_root,
        banner.as_deref(),
        services.as_deref(),
        chrono::Local::now().date_naive(),
    ))
}

/// The check from already gathered inputs. `services` is `None` when they
/// couldn't be listed.
pub fn inspect(
    root: &Path,
    work_root: &Path,
    banner: Option<&str>,
    services: Option<&[ServiceInfo]>,
    today: NaiveDate,
) -> CheckReport {
    let table = support::load_support(work_root);
    let mut report = CheckReport {
        xampp_root: root.to_owned(),
        banner: banner.map(str::to_owned),
        installed_version: None,
        support: None,
        support_recorded: table.iter().map(|e| e.recorded).max().unwrap_or(today),
        targets: Vec::new(),
        service: None,
        my_ini: root.join("mysql").join("bin").join("my.ini"),
        port: None,
        data: None,
        extra_items: Vec::new(),
        leftovers: Vec::new(),
        tablespace_clashes: Vec::new(),
        latest_backup: latest_backup(work_root),
        update_supported: false,
        findings: Vec::new(),
    };
    report.check_version(banner, &table, today);
    report.check_service(root, services);
    report.check_my_ini(root);
    report.check_data(root);
    report.check_folder(root);
    if let Some(message) = support::override_problem(work_root) {
        report.add(Level::Warning, message);
    }
    match &report.latest_backup {
        Some(b) => report.add(
            Level::Info,
            format!(
                "Latest backup: {} ({} database exports, {}). The switch takes a fresh one unless this is under an hour old.",
                b.created_at.format("%Y-%m-%d %H:%M UTC"),
                b.databases,
                if b.complete { "complete" } else { "partial" }
            ),
        ),
        None => report.add(Level::Info, "No backup in the work folder yet. The switch takes an SQL backup of every database before it stops MariaDB."),
    }
    report.add(Level::Info, "This check reads files and the server's version only. It doesn't connect to MariaDB, so logins and table health are checked when preparing.");
    report.update_supported = !report
        .findings
        .iter()
        .any(|f| matches!(f.level, Level::Blocker));
    report
}

impl CheckReport {
    fn add(&mut self, level: Level, message: impl Into<String>) {
        self.findings.push(Finding {
            level,
            message: message.into(),
        });
    }

    fn check_version(
        &mut self,
        banner: Option<&str>,
        table: &[support::LineSupport],
        today: NaiveDate,
    ) {
        let Some(banner) = banner else {
            self.add(
                Level::Blocker,
                "Could not run mysql\\bin\\mysqld.exe --version in this XAMPP folder.",
            );
            return;
        };
        let version = match parse_banner(banner) {
            Some(ServerBanner::MariaDb { version }) => version,
            Some(ServerBanner::MySql { version }) => {
                self.add(Level::Blocker, format!("This XAMPP runs MySQL {version}, not MariaDB. Moving from MySQL to MariaDB is a different migration and isn't supported here."));
                return;
            }
            None => {
                self.add(
                    Level::Blocker,
                    "Could not read a MariaDB version from mysqld.exe --version.",
                );
                return;
            }
        };
        self.installed_version = Some(version.to_string());
        let status = support::assess(&version, table, today);
        match &status {
            SupportStatus::EndOfLife { line, ended } => self.add(Level::Warning, format!("MariaDB {line} stopped getting security fixes on {ended}.")),
            SupportStatus::UnknownLine { line } => self.add(Level::Warning, format!("MariaDB {line} isn't a long-term line this build knows about. Only long-term lines can be updated to.")),
            SupportStatus::Supported { .. } => {
                if let Some(eol) = status.end_of_life_soon(today) {
                    self.add(Level::Warning, format!("MariaDB {} stops getting security fixes on {eol}.", version.line()));
                }
            }
        }
        self.support = Some(status);
        self.targets = support::target_lines(&version, table, today);
        if self.targets.is_empty() {
            self.add(Level::Info, "No newer long-term MariaDB line is known to this build. Newer patch releases of the installed line are listed with the releases.");
        } else if self.targets.iter().any(|t| t.skips_lines) {
            self.add(Level::Info, "Moving more than one line ahead is supported in one step, but query plans, defaults and character sets can change. The choice is confirmed separately.");
        }
    }

    fn check_service(&mut self, root: &Path, services: Option<&[ServiceInfo]>) {
        if let Some(db) = super::control::InstanceMariaDb::for_root(root) {
            use super::control::DbControl;
            self.service = Some(ServiceSummary {
                name: format!("test instance process on port {}", db.port),
                state: if db.is_running() {
                    "Running"
                } else {
                    "Stopped"
                }
                .into(),
                uses_install_my_ini: true,
            });
            return;
        }
        let Some(services) = services else {
            self.add(
                Level::Blocker,
                "Could not list Windows services to find this install's MariaDB service.",
            );
            return;
        };
        let name = match crate::services::find_owned_service(services, root, MYSQLD_EXE) {
            Ok(name) => name,
            Err(e) => {
                self.add(Level::Blocker, e.to_string());
                return;
            }
        };
        let Some(service) = services.iter().find(|s| s.name == name) else {
            self.add(
                Level::Blocker,
                format!("Could not re-read the MariaDB Windows service '{name}'."),
            );
            return;
        };
        let defaults = defaults_file(&service.image_path);
        let uses_install_my_ini = defaults
            .as_deref()
            .is_some_and(|p| same_path(p, &self.my_ini));
        match defaults {
            // Preparing pins settings in mysql\bin\my.ini, which such a
            // server never reads (its default is mysql\my.ini), so the
            // rehearsal wouldn't match what production runs.
            None => self.add(Level::Blocker, "The MariaDB service doesn't name a --defaults-file, so the server doesn't read mysql\\bin\\my.ini, where updating keeps its settings. Reinstall the service with --defaults-file pointing at mysql\\bin\\my.ini (as the XAMPP Control Panel does) before updating."),
            Some(_) if !uses_install_my_ini => self.add(Level::Blocker, "The MariaDB service reads a my.ini outside this install's mysql\\bin folder. Custom service wiring needs manual review."),
            Some(_) => {}
        }
        self.service = Some(ServiceSummary {
            name,
            state: service.state.clone(),
            uses_install_my_ini,
        });
    }

    fn check_my_ini(&mut self, root: &Path) {
        let text = match read_my_ini(&self.my_ini) {
            Ok(text) => text,
            Err(e) => {
                self.add(Level::Blocker, e.to_string());
                return;
            }
        };
        let ini = parse_server_options(&text);
        if ini.includes {
            self.add(
                Level::Blocker,
                "my.ini uses !include or !includedir. Included settings need manual review.",
            );
        }
        if ini.version_groups {
            self.add(Level::Blocker, "my.ini has version-specific groups such as [mysqld-10.4]. They need manual review before a version change.");
        }
        let option = |names: &[&str]| {
            ini.options
                .iter()
                .rev()
                .find(|(k, _)| names.contains(&k.as_str()))
                .map(|(_, v)| v.as_str())
        };
        let has = |prefix: &str| ini.options.iter().any(|(k, _)| k.starts_with(prefix));
        if has("plugin-load") {
            self.add(Level::Blocker, "my.ini loads server plugins (plugin-load). Plugins differ between versions and need manual review.");
        }
        if has("file-key-management")
            || has("innodb-encrypt")
            || has("aria-encrypt")
            || has("encrypt-")
        {
            self.add(Level::Blocker, "my.ini enables data encryption. Encrypted data folders aren't supported by this mode.");
        }
        if has("wsrep") {
            self.add(Level::Blocker, "my.ini configures Galera clustering (wsrep). Clusters aren't supported by this mode.");
        }
        // The switch proves a clean shutdown from new lines in this log. With
        // no name here MariaDB writes to <datadir>\<computer>.err, which the
        // switch would not read, and it would stop the server for nothing.
        if option(&["log-error"]).is_none_or(str::is_empty) {
            self.add(
                Level::Blocker,
                "my.ini doesn't name an error log. Add log_error = \"mysql_error.log\" under [mysqld] (XAMPP's default) and restart MariaDB; the update proves a clean shutdown from that log.",
            );
        }
        // Exact name: XAMPP's own my.ini sets log_bin_trust_function_creators.
        if option(&["log-bin"]).is_some() || has("relay-log") || has("master-") {
            self.add(Level::Warning, "my.ini enables binary logging or replication. Replicas aren't updated by this mode; review them separately.");
        }
        if let Some(bind) = option(&["bind-address"]) {
            if bind != "*" && bind.parse::<std::net::IpAddr>().is_err() {
                self.add(Level::Blocker, "my.ini binds to a host name or several addresses. That endpoint needs manual review.");
            }
        }
        match option(&["port"]).map(|p| p.parse::<u16>()) {
            None => self.port = Some(3306),
            Some(Ok(port)) if port > 0 => self.port = Some(port),
            Some(_) => self.add(
                Level::Blocker,
                "my.ini's port must be a number between 1 and 65535.",
            ),
        }
        let mysql = root.join("mysql");
        if let Some(basedir) = option(&["basedir"]) {
            if !same_path(Path::new(basedir), &mysql) {
                self.add(Level::Blocker, "my.ini's basedir isn't this install's mysql folder. Custom layouts need manual review.");
            }
        }
        if let Some(datadir) = option(&["datadir"]) {
            let datadir = if Path::new(datadir).is_absolute() {
                PathBuf::from(datadir)
            } else {
                mysql.join(datadir)
            };
            if !same_path(&datadir, &mysql.join("data")) {
                self.add(Level::Blocker, "my.ini's data folder isn't mysql\\data in this install. A data folder elsewhere needs manual review.");
            }
        }
        for setting in data_dirs_outside(&ini.options, root) {
            self.add(Level::Blocker, format!(
                "my.ini's {setting} keeps database files outside mysql\\data. The update copies only mysql\\data, \
                 so the new version would upgrade those files in place and rolling back couldn't restore them. \
                 This layout needs manual review."
            ));
        }
        if option(&["sql-mode"]).is_none() {
            self.add(Level::Info, "my.ini doesn't set sql_mode. Preparing pins the current server's default so existing sites don't meet stricter rules.");
        }
    }

    fn check_data(&mut self, root: &Path) {
        if let Some(problem) = external_tablespace_blocker(root) {
            self.add(Level::Blocker, problem);
        }
        let path = root.join("mysql").join("data");
        if !path.is_dir() {
            self.add(Level::Blocker, "mysql\\data is missing.");
            return;
        }
        let mut data = DataSummary {
            path: path.clone(),
            free_bytes: crate::disk::free_space(root),
            ..Default::default()
        };
        if let Ok(entries) = std::fs::read_dir(&path) {
            data.databases = entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter(|e| {
                    let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                    !name.starts_with('#')
                        && !matches!(
                            name.as_str(),
                            "mysql" | "performance_schema" | "sys" | "information_schema"
                        )
                })
                .count();
        }
        let mut space_ids: std::collections::BTreeMap<u32, Vec<String>> = Default::default();
        for entry in walkdir::WalkDir::new(&path)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
        {
            let bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            data.bytes += bytes;
            let ext = entry
                .path()
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            match ext.as_str() {
                "ibd" => {
                    data.innodb_tables += 1;
                    if let (Some(id), Ok(rel)) = (
                        super::tablespaces::ibd_space_id(entry.path()),
                        entry.path().strip_prefix(&path),
                    ) {
                        space_ids
                            .entry(id)
                            .or_default()
                            .push(rel.display().to_string());
                    }
                }
                "myd" => data.myisam_tables += 1,
                "mad" => data.aria_tables += 1,
                _ => {}
            }
            if matches!(ext.as_str(), "myd" | "myi" | "mad" | "mai") {
                data.non_innodb_bytes += bytes;
            }
        }
        self.tablespace_clashes = super::tablespaces::clashes_from(space_ids);
        if let Some(message) = super::tablespaces::clashes_message(&self.tablespace_clashes) {
            self.add(Level::Blocker, message);
        }
        if let Some(free) = data.free_bytes {
            let needed = data.bytes + FREE_SPACE_MARGIN;
            if free < needed {
                self.add(Level::Warning, format!(
                    "The switch copies the data folder, which needs about {} free on this drive; {} is free.",
                    human_bytes(needed),
                    human_bytes(free)
                ));
            }
        }
        if data.myisam_tables + data.aria_tables > 0 {
            self.add(Level::Info, format!(
                "{} MyISAM/Aria tables ({}). Preparing copies them while MariaDB keeps running, and writes to them pause briefly while that happens: about 4 seconds was measured for 2,160 tables and 122 MB.",
                data.myisam_tables + data.aria_tables,
                human_bytes(data.non_innodb_bytes)
            ));
        }
        self.data = Some(data);
    }

    fn check_folder(&mut self, root: &Path) {
        if let Ok(entries) = std::fs::read_dir(root) {
            let mut leftovers: Vec<String> = entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| {
                    let n = n.to_ascii_lowercase();
                    ["mysql-previous-", "mysql-incoming-", "mysql-failed-"]
                        .iter()
                        .any(|p| n.starts_with(p))
                })
                .collect();
            leftovers.sort();
            if !leftovers.is_empty() {
                self.add(Level::Warning, format!(
                    "Earlier MariaDB update folders are still here: {}. Only one previous version is kept, so a new switch waits until they are finalized or removed.",
                    leftovers.join(", ")
                ));
            }
            self.leftovers = leftovers;
        }
        if let Some(message) = crate::component_swap::leftover_warning(root) {
            self.add(Level::Warning, message);
        }
        let Ok(entries) = std::fs::read_dir(root.join("mysql")) else {
            return;
        };
        let mut extra: Vec<ExtraItem> = entries
            .flatten()
            .filter(|e| !is_release_item(&e.file_name().to_string_lossy()))
            .map(|e| ExtraItem {
                name: e.file_name().to_string_lossy().into_owned(),
                bytes: if e.file_type().is_ok_and(|t| t.is_dir()) {
                    crate::disk::dir_size(&e.path())
                } else {
                    e.metadata().map(|m| m.len()).unwrap_or(0)
                },
            })
            .collect();
        extra.sort_by(|a, b| a.name.cmp(&b.name));
        if !extra.is_empty() {
            let names: Vec<_> = extra
                .iter()
                .map(|i| format!("{} ({})", i.name, human_bytes(i.bytes)))
                .collect();
            self.add(
                Level::Info,
                format!(
                    "Carried over to the new MariaDB folder unchanged: {}.",
                    names.join(", ")
                ),
            );
        }
        self.extra_items = extra;
    }
}

/// Items an official zip provides, the data folder, or the files every
/// XAMPP MariaDB folder has. Everything else is listed as carried over.
fn is_release_item(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "bin"
            | "data"
            | "share"
            | "lib"
            | "include"
            | "docs"
            | "copying"
            | "credits"
            | "thirdparty"
            | "readme.md"
            | "readme"
            | "backup"
    ) || name.ends_with(".bat")
}

struct ServerOptions {
    includes: bool,
    version_groups: bool,
    /// `[mysqld]`, `[server]`, `[mariadb]` and `[mariadbd]` options in file
    /// order, names lowercased with `_` as `-`, values unquoted.
    options: Vec<(String, String)>,
}

fn parse_server_options(text: &str) -> ServerOptions {
    let mut parsed = ServerOptions {
        includes: false,
        version_groups: false,
        options: Vec::new(),
    };
    let mut server = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with("!include") {
            parsed.includes = true;
            continue;
        }
        if line.starts_with('[') {
            let group = super::ini::option_group(line)
                .unwrap_or("")
                .to_ascii_lowercase();
            parsed.version_groups |= ["mysqld-", "server-", "mariadb-", "mariadbd-"]
                .iter()
                .any(|p| group.starts_with(p));
            server = super::ini::is_server_group(&group);
            continue;
        }
        if !server {
            continue;
        }
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        let mut key = key.trim().to_ascii_lowercase().replace('_', "-");
        for prefix in ["loose-", "enable-"] {
            if let Some(rest) = key.strip_prefix(prefix) {
                key = rest.to_owned();
            }
        }
        let value = value
            .split(['#', ';'])
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches(['\'', '"'])
            .to_owned();
        parsed.options.push((key, value));
    }
    parsed
}

/// The `--defaults-file` a service command line passes, if any.
fn defaults_file(command: &str) -> Option<PathBuf> {
    let start = command.find("--defaults-file=")?;
    let rest = &command[start + "--defaults-file=".len()..];
    // Quoted as `--defaults-file="C:\X Y\my.ini"` or `"--defaults-file=C:\X Y\my.ini"`.
    let whole_argument_quoted = command[..start].ends_with('"');
    let value = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None if whole_argument_quoted => rest.split('"').next()?,
        None => rest.split_whitespace().next()?,
    };
    Some(PathBuf::from(value))
}

/// Case-insensitive comparison that ignores slash direction and `.`/`..`.
/// my.ini settings (as `name = "value"`) that keep InnoDB or Aria files
/// outside `mysql\data`. A copy of `mysql\data` (the MariaDB switch, the full
/// upgrade's cold snapshot) leaves those files out, and the new version
/// upgrades them in place. A missing my.ini is reported elsewhere.
pub fn data_outside_datadir(root: &Path) -> Vec<String> {
    let mut outside = std::fs::read_to_string(root.join("mysql").join("bin").join("my.ini"))
        .map(|text| data_dirs_outside(&parse_server_options(&text).options, root))
        .unwrap_or_default();
    if let Some(problem) = external_tablespace_blocker(root) {
        outside.push(problem);
    }
    outside
}

pub(crate) fn external_tablespace_blocker(root: &Path) -> Option<String> {
    mysql_folder_link_blocker(&root.join("mysql"))
        .or_else(|| external_tablespace_blocker_in(&root.join("mysql/data")))
}

/// A MariaDB folder that is itself a junction or symbolic link. The swap
/// renames the link and writes a real folder in its place, so the databases
/// would silently move to the install's drive and the copy the link points
/// to would be left stale (pass 31 L1).
pub(crate) fn mysql_folder_link_blocker(mysql: &Path) -> Option<String> {
    crate::cutover::is_link(mysql).then(|| {
        format!(
            "{} is a junction or symbolic link. The update renames this folder, so it would move the link and put the new MariaDB and its data on this drive, leaving the folder the link points to out of date. Run it on a real folder instead",
            mysql.display()
        )
    })
}

/// [`external_tablespace_blocker`] for a data folder given directly, such as
/// the `data` of a bare MariaDB folder a switch kept as `mysql-failed-*`.
pub(crate) fn external_tablespace_blocker_in(data: &Path) -> Option<String> {
    let data = data.to_path_buf();
    if !data.exists() {
        return None;
    }
    // The walk below starts inside the folder, so a data folder that is
    // itself a junction needs its own check. The copy refuses it, but only
    // after MariaDB has been stopped (pass 31 M1).
    if crate::cutover::is_link(&data) {
        return Some(format!(
            "{} is a junction or symbolic link. The update copies the data folder and can't copy through a link, so it would only find out after stopping MariaDB. Move the databases into a real mysql\\data folder or upgrade this layout manually",
            data.display()
        ));
    }
    for entry in walkdir::WalkDir::new(&data).min_depth(1) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => return Some(format!("couldn't inspect database files for external tablespaces ({e}); nothing was changed")),
        };
        if entry
            .path()
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("isl"))
        {
            return Some(format!("{} references an external InnoDB tablespace (DATA DIRECTORY). A data-folder copy cannot preserve it for rollback; upgrade this layout manually", entry.path().display()));
        }
        // Windows' symbolic database links (`<db>.sym` holding a folder
        // path) and linked folders keep a database's files elsewhere: the
        // copy carries only the pointer, so the new server would upgrade the
        // only copy of that data in place and rollback couldn't restore it.
        if entry
            .path()
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("sym"))
        {
            return Some(format!("{} links a database to a folder outside the data folder. A data-folder copy cannot preserve it for rollback; upgrade this layout manually", entry.path().display()));
        }
        if entry.path_is_symlink() {
            return Some(format!("{} is a link (junction or symbolic link) inside the data folder. A data-folder copy cannot preserve what it points to for rollback; upgrade this layout manually", entry.path().display()));
        }
    }
    None
}

fn data_dirs_outside(options: &[(String, String)], root: &Path) -> Vec<String> {
    let data = root.join("mysql").join("data");
    let mut found = Vec::new();
    for name in [
        "innodb-data-home-dir",
        "innodb-log-group-home-dir",
        "innodb-undo-directory",
        "aria-log-dir-path",
    ] {
        let Some(value) = options
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
        else {
            continue;
        };
        let outside = if value.is_empty() {
            // An empty home dir lets innodb_data_file_path name files anywhere.
            name == "innodb-data-home-dir"
        } else {
            let path = PathBuf::from(value.replace('/', "\\"));
            let resolved = if path.is_absolute() {
                path
            } else {
                data.join(path)
            };
            !crate::services::path_is_strictly_under_root(&resolved, &data).unwrap_or(false)
        };
        if outside {
            found.push(format!("{} = \"{value}\"", name.replace('-', "_")));
        }
    }
    found
}

fn same_path(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| {
        let text = p.to_string_lossy().replace('/', "\\");
        crate::safety_io::normalized(Path::new(&text))
            .map(|p| {
                p.to_string_lossy()
                    .trim_end_matches('\\')
                    .to_ascii_lowercase()
            })
            .ok()
    };
    matches!((key(a), key(b)), (Some(a), Some(b)) if a == b)
}

pub(crate) fn latest_backup(work_root: &Path) -> Option<BackupSummary> {
    let dir = crate::manifest::WorkspaceLayout::new(work_root.to_owned()).backups;
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let manifest = crate::manifest::BackupManifest::load(&e.path()).ok()?;
            Some(BackupSummary {
                path: e.path(),
                created_at: manifest.created_at,
                complete: !manifest.databases.is_empty() && manifest.is_complete(),
                databases: manifest.databases.len(),
            })
        })
        .max_by_key(|b| b.created_at)
}

fn human_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let mb = bytes as f64 / MB;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{mb:.0} MB")
    }
}

/// my.ini as UTF-8 text, with an error that says which of missing,
/// unreadable or not UTF-8 it is (only UTF-8 is supported).
pub(crate) fn read_my_ini(path: &Path) -> crate::Result<String> {
    let bytes = std::fs::read(path).map_err(|e| {
        crate::MigrateError::GateBlocked(if e.kind() == std::io::ErrorKind::NotFound {
            "mysql\\bin\\my.ini is missing.".to_string()
        } else {
            format!("mysql\\bin\\my.ini can't be read ({e}).")
        })
    })?;
    String::from_utf8(bytes).map_err(|_| {
        crate::MigrateError::GateBlocked(
            "mysql\\bin\\my.ini isn't UTF-8 text (it may be saved in a legacy ANSI code page); save it as UTF-8 \
             (Notepad: Save as > Encoding: UTF-8) and check again."
                .into(),
        )
    })
}

#[cfg(test)]
#[path = "inventory_tests.rs"]
mod tests;
