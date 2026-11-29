//! The Tomcat switch, rollback, recovery and finalize (B4,
//! docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §5).
//!
//! The switch installs a prepared Tomcat (`prepare`) as the install's
//! `tomcat` folder, following the PHP switch step for step:
//!
//! 1. the journal (`tomcat-update-journal.json`) is written before anything
//!    changes, with everything a rollback needs: both versions, how Tomcat
//!    runs, the service's settings, the XAMPP-root files that will be edited
//!    (their originals are copied into the work folder first);
//! 2. the prepared tree is copied to `<xampp>\tomcat-incoming-<version>`
//!    (Tomcat keeps running; same drive, so the renames below are
//!    all-or-nothing);
//! 3. if Tomcat runs as a service and is running, the pages it and Apache
//!    serve are recorded (baseline);
//! 4. the service is stopped;
//! 5. `tomcat` is renamed to an unused `tomcat-previous-<old version>[-N]`,
//!    then the incoming folder becomes `tomcat`. From here on nothing is
//!    cancellable: the switch runs to the end or rolls back;
//! 6. on a line change (8.5 -> 9.0 ...): `xampp-control.ini` and
//!    `catalina_service.bat` name the new program, and the service is
//!    repointed in place (its command line and display name, plus the Java 9
//!    options procrun needs) instead of being deleted and created again;
//! 7. the service is started again if it was running. With no service, Tomcat
//!    is started once by this app on its own ports, checked, and stopped
//!    again, because the Control Panel's Tomcat isn't the app's to start;
//! 8. the pages are checked against the baseline. A regression rolls back
//!    (by default).
//!
//! The previous Tomcat folder is kept until finalize. Nothing is ever
//! deleted by a rollback: the new folder is moved aside to
//! `tomcat-failed-...`.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::env::{Env, LiveEnv, OwnedStart};
use super::prepare::{self, PreparedMarker};
use super::root_files::{self, RootEdit, RootFileBackup};
use super::watch::{self, Probe};
use crate::component_service::StartType;
use crate::component_version::ComponentVersion;
use crate::error::{MigrateError, Result};

pub const JOURNAL_FILE: &str = "tomcat-update-journal.json";
const BACKUP_DIR: &str = "tomcat-update";
const PREVIOUS_PREFIX: &str = "tomcat-previous-";
const INCOMING_PREFIX: &str = "tomcat-incoming-";
const FAILED_PREFIX: &str = "tomcat-failed-";
const RENAME_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
const STOP_WAIT: Duration = Duration::from_secs(60);
const START_WAIT: Duration = Duration::from_secs(120);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_secs(1);
const POST_START_ATTEMPTS: u32 = 6;
const POST_START_DELAY: Duration = Duration::from_secs(2);

/// In order: a later step implies the earlier ones happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchStep {
    Started,
    Copied,
    Stopped,
    OldMovedAside,
    Swapped,
    RootFilesChanged,
    ServiceChanged,
    TomcatStarted,
    /// Done and verified; the previous Tomcat is kept until finalize.
    Switched,
    RolledBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunMode {
    /// A Windows service runs Tomcat.
    Service,
    /// No service: Tomcat is started from the XAMPP Control Panel.
    ControlPanel,
}

/// The service as it was before the switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSnapshot {
    pub name: String,
    pub image_path: String,
    pub display_name: String,
    pub description: Option<String>,
    pub account: String,
    /// `Parameters\Java\Options9` before; `None`: it wasn't there.
    pub options9: Option<Vec<String>>,
}

/// What the switch sets on the service (only on a line change).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServicePlan {
    pub image_path: String,
    pub display_name: String,
    /// The `Options9` to write; `None`: leave the registry alone.
    pub options9: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchJournal {
    pub xampp_root: PathBuf,
    pub mode: RunMode,
    pub from_version: String,
    pub to_version: String,
    pub from_major: u32,
    pub to_major: u32,
    pub line_change: bool,
    pub javax_conversion: bool,
    /// The service was running when the switch began.
    pub was_running: bool,
    #[serde(default)]
    pub service: Option<ServiceSnapshot>,
    /// What the switch changes on the service; `None` on a patch update.
    #[serde(default)]
    pub service_plan: Option<ServicePlan>,
    pub previous_dir: PathBuf,
    pub incoming_dir: PathBuf,
    /// Where a rolled-back new Tomcat (or an unused incoming copy) was moved.
    #[serde(default)]
    pub failed_dir: Option<PathBuf>,
    /// Originals of the XAMPP-root files the switch edits.
    #[serde(default)]
    pub root_files: Vec<RootFileBackup>,
    pub auto_rollback: bool,
    pub step: SwitchStep,
    /// `Some(false)`: the switch finished but a check failed and it wasn't
    /// rolled back (automatic rollback was off).
    #[serde(default)]
    pub verified: Option<bool>,
    #[serde(default)]
    pub message: Option<String>,
    pub started_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl SwitchJournal {
    fn set(&mut self, work_root: &Path, step: SwitchStep) -> Result<()> {
        self.step = step;
        self.save(work_root)
    }

    fn save(&mut self, work_root: &Path) -> Result<()> {
        self.updated_at = Utc::now();
        crate::component_swap::save_journal(&journal_path(work_root), self)?;
        Ok(())
    }

    /// Still in progress, or switched but not finalized.
    pub fn is_open(&self) -> bool {
        self.step != SwitchStep::RolledBack
    }

    fn service_name(&self) -> Option<&str> {
        self.service.as_ref().map(|s| s.name.as_str())
    }
}

pub fn journal_path(work_root: &Path) -> PathBuf {
    work_root.join(JOURNAL_FILE)
}

/// Missing is `None`; present but unreadable is an error, never "no update".
pub fn load_journal(work_root: &Path) -> Result<Option<SwitchJournal>> {
    match std::fs::read(journal_path(work_root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "the Tomcat recovery journal ({JOURNAL_FILE}) is unreadable; preserve it and restore a \
                 readable copy before rolling back, finalizing or starting another Tomcat update"
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub struct SwitchOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    /// A prepared version.
    pub version: &'a str,
    /// Roll back straight away if anything fails after the service is
    /// stopped (on by default).
    pub auto_rollback: bool,
    /// The person has read that Tomcat 10+ uses jakarta and converts javax
    /// web apps when it starts.
    pub accept_javax_conversion: bool,
    /// The install folder typed again to confirm.
    pub typed_root: &'a str,
    pub allow_production_writes: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SwitchOutcome {
    Switched,
    /// Failed, and the previous Tomcat is back.
    RolledBack {
        reason: String,
    },
    /// Failed and not rolled back (automatic rollback off, or the rollback
    /// failed too): run `tomcat rollback`.
    NeedsRollback {
        reason: String,
    },
}

/// The start-and-check this app runs itself when no service exists.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Verification {
    pub started: bool,
    pub http_port: Option<u16>,
    pub probes: Vec<Probe>,
    pub severe: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SwitchReport {
    pub from_version: String,
    pub to_version: String,
    pub mode: RunMode,
    pub service: Option<String>,
    pub outcome: SwitchOutcome,
    /// Each change made outside the `tomcat` folder.
    pub root_file_changes: Vec<String>,
    pub service_changes: Vec<String>,
    pub baseline: Vec<Probe>,
    pub after: Vec<Probe>,
    pub regressions: Vec<String>,
    pub verification: Option<Verification>,
    pub warnings: Vec<String>,
    pub previous_dir: PathBuf,
    pub journal: SwitchJournal,
}

// ---- the live entry points -------------------------------------------------

pub fn run_tomcat_switch(opts: SwitchOptions) -> Result<SwitchReport> {
    switch_with(&LiveEnv::new(), &opts)
}

fn authorize(root: &Path, typed: &str, allow: bool, action: &str) -> Result<()> {
    if !allow {
        return Err(MigrateError::GateBlocked(format!(
            "{} is a real install. {action} needs production-write authorization (CLI: --approve \
             with --confirm-root and XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1, or typing the XAMPP \
             folder in the app, elevated).",
            root.display()
        )));
    }
    crate::component_swap::confirm_typed_root(typed, root)
}

fn resolve(xampp_root: Option<&Path>) -> Result<PathBuf> {
    crate::mariadb_update::resolve_root(xampp_root)
}

struct Prepared {
    dir: PathBuf,
    marker: PreparedMarker,
}

fn version_numbers(version: &str) -> Result<ComponentVersion> {
    ComponentVersion::parse_release(version).ok_or_else(|| {
        MigrateError::GateBlocked(format!("{version} isn't a Tomcat release number"))
    })
}

/// The prepared Tomcat must exist, have passed prepare, be for this install,
/// have been built from the Tomcat the install has now, and be unchanged.
fn check_prepared(work: &Path, root: &Path, version: &str, current: &str) -> Result<Prepared> {
    let marker = prepare::load_marker(work, version).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "Tomcat {version} hasn't been prepared; run `tomcat prepare {version}` first"
        ))
    })?;
    if !marker.ready {
        return Err(MigrateError::GateBlocked(format!(
            "Tomcat {version} didn't pass prepare; see reports\\tomcat-prepare.json"
        )));
    }
    if marker.version != version {
        return Err(MigrateError::GateBlocked(
            "the prepared Tomcat's version doesn't match; prepare it again".into(),
        ));
    }
    if crate::safety_io::normalized(&marker.xampp_root)? != crate::safety_io::normalized(root)? {
        return Err(MigrateError::GateBlocked(format!(
            "Tomcat {version} was prepared for {}, not {}; prepare it for this install",
            marker.xampp_root.display(),
            root.display()
        )));
    }
    if marker.from_version != current {
        return Err(MigrateError::GateBlocked(format!(
            "this install's Tomcat is {current} but Tomcat {version} was prepared from {}; prepare it again",
            marker.from_version
        )));
    }
    let dir = prepare::prepared_dir(work, version);
    let changed = |e: MigrateError| {
        MigrateError::GateBlocked(format!(
            "Tomcat changed since it was prepared; prepare it again ({e})"
        ))
    };
    marker.verify_source(root).map_err(changed)?;
    marker.verify_files(&dir).map_err(changed)?;
    let (from, to) = (version_numbers(current)?, version_numbers(version)?);
    if marker.line_change
        != (format!("{}.{}", from.major, from.minor) != format!("{}.{}", to.major, to.minor))
    {
        return Err(MigrateError::GateBlocked(
            "the preparation's line change doesn't match the versions; prepare it again".into(),
        ));
    }
    for needed in [
        PathBuf::from("lib").join("catalina.jar"),
        PathBuf::from("conf").join("server.xml"),
        PathBuf::from("bin").join("bootstrap.jar"),
    ] {
        if !dir.join(&needed).is_file() {
            return Err(MigrateError::GateBlocked(format!(
                "the prepared Tomcat in {} is incomplete (no {}); prepare it again",
                dir.display(),
                needed.display()
            )));
        }
    }
    Ok(Prepared { dir, marker })
}

/// `tomcat-previous-<version>[-N]`: a free sibling, never an existing one.
fn next_previous_dir(root: &Path, version: &str) -> Result<PathBuf> {
    for number in 1..=10_000 {
        let suffix = if number == 1 {
            String::new()
        } else {
            format!("-{number}")
        };
        let candidate = root.join(format!("{PREVIOUS_PREFIX}{version}{suffix}"));
        match std::fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(e) => return Err(e.into()),
            Ok(_) => continue,
        }
    }
    Err(MigrateError::GateBlocked(
        "no unused previous-Tomcat folder name is available; preserve the existing copies and review the installation"
            .into(),
    ))
}

/// `tomcat-previous-*` folders in the install.
pub fn previous_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    crate::component_swap::previous_dirs(root, PREVIOUS_PREFIX)
}

fn failed_dir_name(root: &Path, version: &str) -> PathBuf {
    let base = format!(
        "{FAILED_PREFIX}{version}-{}",
        Utc::now().format("%Y%m%d-%H%M%S")
    );
    let mut candidate = root.join(&base);
    let mut n = 2;
    while candidate.exists() {
        candidate = root.join(format!("{base}-{n}"));
        n += 1;
    }
    candidate
}

fn installed_version(root: &Path) -> Option<String> {
    crate::extra_components::tomcat_version(&root.join("tomcat"))
}

/// Polls `f` until it is true or `total` has gone by (as counted by the
/// pauses, so a fake that doesn't sleep finishes at once).
fn poll(env: &dyn Env, total: Duration, mut f: impl FnMut() -> bool) -> bool {
    let mut waited = Duration::ZERO;
    loop {
        if f() {
            return true;
        }
        if waited >= total {
            return false;
        }
        env.pause(POLL);
        waited += POLL;
    }
}

/// The `Options9` the new build's `bin\service.bat` hands procrun
/// (`JVM9_OPTIONS`), read from the prepared tree.
pub fn read_jvm9_options(tomcat: &Path) -> Result<Vec<String>> {
    let bytes = std::fs::read(tomcat.join("bin").join("service.bat")).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "the new Tomcat's bin\\service.bat can't be read ({e})"
        ))
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let re = regex::Regex::new(r#"(?im)^[ \t]*set[ \t]+"?JVM9_OPTIONS=([^"\r\n]*)"?[ \t]*\r?$"#)
        .unwrap();
    let mut out: Vec<String> = Vec::new();
    for c in re.captures_iter(&text) {
        let value = c[1].trim();
        let value = value.strip_prefix("%JVM9_OPTIONS%").unwrap_or(value);
        for item in value.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            if !out.iter().any(|o| o == item) {
                out.push(item.to_owned());
            }
        }
    }
    if out.is_empty() {
        return Err(MigrateError::GateBlocked(
            "the Java 9 options couldn't be read from the new Tomcat's bin\\service.bat, so the service \
             can't be repointed to it; nothing was changed"
                .into(),
        ));
    }
    Ok(out)
}

/// The service's command line pointing at the new program: only the
/// executable's name changes; the quoting and `//RS//<name>` stay.
pub fn repointed_image_path(image: &str, new_major: u32) -> Result<String> {
    let re = regex::Regex::new(r"(?i)(\\bin\\)tomcat\d*\.exe").unwrap();
    if !re.is_match(image) {
        return Err(MigrateError::GateBlocked(format!(
            "the Tomcat service's command line ({image}) isn't the form Tomcat's service program creates, so \
             it can't be repointed; update it by hand or reinstall the service"
        )));
    }
    Ok(re
        .replace(
            image,
            regex::NoExpand(&format!("\\bin\\{}", root_files::exe_name(new_major))),
        )
        .into_owned())
}

// ---- the switch --------------------------------------------------------------

struct Gathered {
    root: PathBuf,
    prepared: Prepared,
    mode: RunMode,
    snapshot: Option<ServiceSnapshot>,
    plan: Option<ServicePlan>,
    was_running: bool,
    edits: Vec<RootEdit>,
    from_version: String,
    from: ComponentVersion,
    to: ComponentVersion,
    java: Option<(PathBuf, Option<u32>)>,
    warnings: Vec<String>,
}

#[derive(Default)]
struct Progress {
    baseline: Vec<Probe>,
    after: Vec<Probe>,
    regressions: Vec<String>,
    root_file_changes: Vec<String>,
    service_changes: Vec<String>,
    verification: Option<Verification>,
    warnings: Vec<String>,
}

pub fn switch_with(env: &dyn Env, opts: &SwitchOptions) -> Result<SwitchReport> {
    let root = resolve(opts.xampp_root)?;
    let work = opts.work_root;
    crate::safety_io::separate(&root, work)?;
    crate::safety_io::require_supported_paths(&root, work)?;
    authorize(
        &root,
        opts.typed_root,
        opts.allow_production_writes,
        "Updating Tomcat",
    )?;
    env.require_elevated("Updating Tomcat")?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::work_root_guard::assert_independent_work_root_access(work, "update Tomcat")?;
    crate::component_swap::ensure_no_other_update(work, crate::component_swap::Component::Tomcat)?;
    crate::component_swap::ensure_no_full_upgrade_open(work)?;
    if let Some(j) = load_journal(work)?.filter(SwitchJournal::is_open) {
        return Err(MigrateError::GateBlocked(format!(
            "a Tomcat update from {} to {} is {}; finalize, roll back or recover it first",
            j.from_version,
            j.to_version,
            if j.step == SwitchStep::Switched {
                "waiting to be finalized"
            } else {
                "unfinished"
            }
        )));
    }
    let g = gather(env, &root, work, opts)?;
    env.claim_install(&root, work)?;
    run_switch(env, work, opts, g)
}

/// Every check that can refuse, before anything changes.
fn gather(env: &dyn Env, root: &Path, work: &Path, opts: &SwitchOptions) -> Result<Gathered> {
    if let Some(power) = crate::component_power::load_journal(work, "tomcat")? {
        use crate::component_power::PowerState;
        match power.state {
            PowerState::TurningOff | PowerState::TurningOn => {
                return Err(MigrateError::GateBlocked(
                    "turning Tomcat off or back on was interrupted; finish that first (run Turn off or Turn back on again)"
                        .into(),
                ))
            }
            PowerState::Off => {
                return Err(MigrateError::GateBlocked(
                    "Tomcat is turned off; turn it back on first, then update it".into(),
                ))
            }
            PowerState::On => {}
        }
    }
    let tomcat = root.join("tomcat");
    if !tomcat.is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "{} has no tomcat folder, so there is no Tomcat to update",
            root.display()
        )));
    }
    if std::fs::symlink_metadata(&tomcat)?.file_type().is_symlink() {
        return Err(MigrateError::GateBlocked(
            "the tomcat folder is a link; renaming it would move the link, not Tomcat. Nothing was changed"
                .into(),
        ));
    }
    let from_version = installed_version(root)
        .ok_or_else(|| MigrateError::Other("couldn't read this install's Tomcat version".into()))?;
    let prepared = check_prepared(work, root, opts.version, &from_version)?;
    let (from, to) = (
        version_numbers(&from_version)?,
        version_numbers(opts.version)?,
    );
    if to <= from {
        return Err(MigrateError::GateBlocked(format!(
            "Tomcat {} isn't newer than the installed {from_version}; an update only goes forward",
            opts.version
        )));
    }
    let line_change = prepared.marker.line_change;
    let mut warnings = Vec::new();

    // The target must still be offered: Java, support.
    let check = env.check(root, work);
    let to_line = format!("{}.{}", to.major, to.minor);
    let target = check
        .targets
        .iter()
        .find(|t| t.line == to_line)
        .ok_or_else(|| {
            MigrateError::GateBlocked(format!(
                "Tomcat {to_line} isn't a line this install can update to now; nothing was changed"
            ))
        })?;
    if !target.available {
        return Err(MigrateError::GateBlocked(
            target.refusal.clone().unwrap_or_else(|| {
                format!("Tomcat {to_line} can't be chosen for this install now")
            }),
        ));
    }
    if (prepared.marker.javax_conversion || target.javax_conversion)
        && !opts.accept_javax_conversion
    {
        return Err(MigrateError::GateBlocked(format!(
            "Tomcat {to_line} uses the jakarta namespace, so Tomcat converts your javax web apps when it starts \
             and some may not work. Acknowledge that (CLI: --accept-javax-conversion) to go ahead; nothing was changed"
        )));
    }
    let java = check
        .target_java
        .as_ref()
        .and_then(|t| t.java.as_ref())
        .map(|j| (j.path.join("bin").join("java.exe"), j.feature));

    // Mode.
    let services = env.services_from(&tomcat)?;
    let (mode, snapshot, plan, was_running) = match services.len() {
        0 => {
            if let Some(why) = env.control_panel_tomcat(root)? {
                return Err(MigrateError::GateBlocked(format!(
                    "Tomcat is running from the XAMPP Control Panel ({why}). Stop it there first; XAMPP Toolbox \
                     doesn't end programs it didn't start. Nothing was changed"
                )));
            }
            (RunMode::ControlPanel, None, None, false)
        }
        1 => {
            let name = &services[0];
            let (snapshot, plan, running) =
                gather_service(env, name, &prepared, line_change, to.major, &to_line, &mut warnings)?;
            (RunMode::Service, Some(snapshot), plan, running)
        }
        _ => {
            return Err(MigrateError::GateBlocked(format!(
                "more than one Tomcat service runs from this folder: {}; XAMPP Toolbox updates one at a time",
                services.join(", ")
            )))
        }
    };

    let edits = if line_change {
        root_files::plan(root, from.major, to.major)?
    } else {
        Vec::new()
    };
    let needed = crate::disk::checked_dir_size(&prepared.dir)?.saturating_add(128 << 20);
    crate::disk::require_free_space(root, needed, "the incoming Tomcat copy")?;
    Ok(Gathered {
        root: root.to_path_buf(),
        prepared,
        mode,
        snapshot,
        plan,
        was_running,
        edits,
        from_version,
        from,
        to,
        java,
        warnings,
    })
}

fn gather_service(
    env: &dyn Env,
    name: &str,
    prepared: &Prepared,
    line_change: bool,
    new_major: u32,
    new_line: &str,
    warnings: &mut Vec<String>,
) -> Result<(ServiceSnapshot, Option<ServicePlan>, bool)> {
    let config = env.services().config(name)?;
    if !config.runs_without_password() {
        return Err(MigrateError::GateBlocked(format!(
            "The Tomcat service runs as {}. XAMPP Toolbox can't change a service whose account needs a \
             password; update it by hand or switch the service to Local System first.",
            config.account
        )));
    }
    let state = env.services().query(name)?;
    if state.start_type == StartType::Disabled {
        return Err(MigrateError::GateBlocked(
            "the Tomcat service is disabled; turn it back on first, then update it".into(),
        ));
    }
    let mut snapshot = ServiceSnapshot {
        name: name.to_owned(),
        image_path: config.image_path.clone(),
        display_name: config.display_name.clone(),
        description: config.description.clone(),
        account: config.account.clone(),
        options9: None,
    };
    if !line_change {
        return Ok((snapshot, None, state.running));
    }
    // A line change repoints the service in place: procrun keeps its
    // settings under the service's name, and the folder doesn't change.
    let image = repointed_image_path(&config.image_path, new_major)?;
    if !prepared
        .dir
        .join("bin")
        .join(root_files::exe_name(new_major))
        .is_file()
    {
        return Err(MigrateError::GateBlocked(format!(
            "the prepared Tomcat has no bin\\{}, so the service can't be pointed at it",
            root_files::exe_name(new_major)
        )));
    }
    let existing = env.procrun().options9(name)?;
    snapshot.options9 = existing.clone();
    let feature = env.service_java_feature(name);
    // Procrun ignores Options9 on Java 8, so it is written unless the
    // service's Java is known to be Java 8 or older.
    let options9 = if existing.is_none() && feature.is_none_or(|f| f >= 9) {
        if feature.is_none() {
            warnings.push(
                "The service's Java couldn't be told, so the Java 9 options were added in case it is Java 9 or newer; Java 8 ignores them."
                    .into(),
            );
        }
        Some(read_jvm9_options(&prepared.dir)?)
    } else {
        None
    };
    let plan = ServicePlan {
        image_path: image,
        display_name: format!("Apache Tomcat {new_line} {name}"),
        options9,
    };
    Ok((snapshot, Some(plan), state.running))
}

fn run_switch(
    env: &dyn Env,
    work: &Path,
    opts: &SwitchOptions,
    g: Gathered,
) -> Result<SwitchReport> {
    let root = g.root.clone();
    let incoming = root.join(format!("{INCOMING_PREFIX}{}", opts.version));
    if incoming.exists() {
        // An earlier switch's unused copy, named for this exact version.
        std::fs::remove_dir_all(&incoming)?;
    }
    let mut journal = SwitchJournal {
        xampp_root: root.clone(),
        mode: g.mode,
        from_version: g.from_version.clone(),
        to_version: opts.version.to_owned(),
        from_major: g.from.major,
        to_major: g.to.major,
        line_change: g.prepared.marker.line_change,
        javax_conversion: g.prepared.marker.javax_conversion,
        was_running: g.was_running,
        service: g.snapshot.clone(),
        service_plan: g.plan.clone(),
        previous_dir: next_previous_dir(&root, &g.from_version)?,
        incoming_dir: incoming.clone(),
        failed_dir: None,
        root_files: Vec::new(),
        auto_rollback: opts.auto_rollback,
        step: SwitchStep::Started,
        verified: None,
        message: None,
        started_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let mut progress = Progress {
        warnings: g.warnings.clone(),
        ..Progress::default()
    };

    // Until the service is stopped, the incoming copy is the only change to
    // the install; any failure or cancellation up to there removes it again.
    let before_stop = (|| -> Result<()> {
        crate::component_swap::archive_history(work, &journal_path(work))?;
        // The originals of the files that will be edited are saved and
        // recorded before the first change.
        if !g.edits.is_empty() {
            let dir = work
                .join(BACKUP_DIR)
                .join(format!("root-files-{}", Utc::now().format("%Y%m%d-%H%M%S")));
            journal.root_files = root_files::back_up(&dir, &g.edits)?;
        }
        journal.save(work)?;
        crate::jobs::report_progress(
            "Copying the new Tomcat next to the current one (Tomcat keeps running)",
        );
        let inventory = g.prepared.marker.files.as_ref().ok_or_else(|| {
            MigrateError::GateBlocked(
                "Tomcat was prepared without file hashes; prepare it again".into(),
            )
        })?;
        crate::component_swap::copy_verified(&g.prepared.dir, &incoming, inventory)?;
        journal.set(work, SwitchStep::Copied)?;

        if g.was_running {
            crate::jobs::report_progress("Checking Tomcat's pages before the switch");
            progress.baseline = watch::take(env, &watch::urls(&root));
            if watch::passing_count(&progress.baseline) == 0 {
                progress.warnings.push(
                    "No page answered before the switch, so nothing could be compared afterwards."
                        .into(),
                );
            }
        }
        // Last point to cancel: only the incoming copy has changed.
        crate::jobs::check_cancelled()?;
        g.prepared.marker.verify_source(&root)?;
        Ok(())
    })();
    if let Err(e) = before_stop {
        return Err(abandon_before_stop(&mut journal, work, &incoming, e));
    }

    // Past the last cancellation point.
    let result = crate::jobs::uncancellable_guarded(|| {
        after_copy(env, work, &g, &mut journal, &mut progress)
    });

    let outcome = match result {
        Ok(()) => {
            journal.message = None;
            journal.verified = Some(true);
            let mut saved = false;
            for _ in 0..3 {
                if journal.set(work, SwitchStep::Switched).is_ok() {
                    saved = true;
                    break;
                }
            }
            if !saved {
                journal.message = Some(
                    "The switch succeeded but the journal couldn't be updated; run tomcat status before changing anything else."
                        .into(),
                );
                let _ = journal.save(work);
            }
            SwitchOutcome::Switched
        }
        Err(e) => {
            let reason =
                if !matches!(e, MigrateError::Cancelled) && journal.step >= SwitchStep::Swapped {
                    crate::failure_logs::append(
                        &e.to_string(),
                        &root,
                        &[crate::failure_logs::Server::Tomcat],
                    )
                } else {
                    crate::diagnostics::sanitize(&e.to_string())
                };
            journal.message = Some(reason.clone());
            let _ = journal.save(work);
            if journal.auto_rollback || journal.step <= SwitchStep::OldMovedAside {
                match rollback_with(env, &mut journal, work, true) {
                    Ok(_) => SwitchOutcome::RolledBack { reason },
                    Err(rollback_error) => SwitchOutcome::NeedsRollback {
                        reason: format!(
                            "{reason}; then the rollback failed: {rollback_error}. {}",
                            state_phrase(env, &journal)
                        ),
                    },
                }
            } else {
                journal.verified = Some(false);
                journal.message = Some(format!(
                    "{reason}. Run `tomcat rollback --approve --confirm-root <folder>` to put the previous Tomcat back."
                ));
                let _ = journal.save(work);
                SwitchOutcome::NeedsRollback {
                    reason: format!(
                        "{reason}. {} Run `tomcat rollback --approve --confirm-root <folder>` to put the previous Tomcat back.",
                        state_phrase(env, &journal)
                    ),
                }
            }
        }
    };
    Ok(SwitchReport {
        from_version: journal.from_version.clone(),
        to_version: journal.to_version.clone(),
        mode: journal.mode,
        service: journal.service_name().map(str::to_owned),
        outcome,
        root_file_changes: progress.root_file_changes,
        service_changes: progress.service_changes,
        baseline: progress.baseline,
        after: progress.after,
        regressions: progress.regressions,
        verification: progress.verification,
        warnings: progress.warnings,
        previous_dir: journal.previous_dir.clone(),
        journal,
    })
}

/// Nothing but the incoming copy changed: remove it and close the journal.
fn abandon_before_stop(
    journal: &mut SwitchJournal,
    work: &Path,
    incoming: &Path,
    error: MigrateError,
) -> MigrateError {
    let removed = if incoming.exists() {
        std::fs::remove_dir_all(incoming)
    } else {
        Ok(())
    };
    journal.message = Some(format!("{error}; nothing was changed"));
    let closed = journal.set(work, SwitchStep::RolledBack);
    match (removed, closed) {
        (Ok(()), Ok(())) => error,
        (Err(cleanup), _) if incoming.exists() => MigrateError::GateBlocked(format!(
            "{error}. Tomcat wasn't switched, but the partial copy {} couldn't be removed ({cleanup}); nothing uses it, delete it by hand",
            incoming.display()
        )),
        (_, Err(save)) => MigrateError::GateBlocked(format!(
            "{error}. Tomcat wasn't switched, but the journal couldn't be closed ({save}); run `tomcat rollback` to close it"
        )),
        _ => error,
    }
}

fn state_phrase(env: &dyn Env, journal: &SwitchJournal) -> String {
    match (journal.mode, journal.service_name()) {
        (RunMode::Service, Some(name)) => match env.services().query(name) {
            Ok(s) if s.running => format!("The {name} service is running."),
            Ok(_) => format!("The {name} service is stopped, so Tomcat is down; start it once the folders are right."),
            Err(e) => format!("Whether the {name} service runs can't be told ({e})."),
        },
        _ => "Tomcat isn't running from this app.".into(),
    }
}

/// Everything from stopping the service on.
fn after_copy(
    env: &dyn Env,
    work: &Path,
    g: &Gathered,
    journal: &mut SwitchJournal,
    progress: &mut Progress,
) -> Result<()> {
    let root = &g.root;
    let tomcat = root.join("tomcat");
    let old_ports = watch::read_ports(&tomcat).unwrap_or_default();

    // Stop.
    if let (RunMode::Service, Some(name), true) = (g.mode, journal.service_name(), g.was_running) {
        crate::jobs::report_progress(&format!("Stopping the {name} service"));
        env.services().stop(name)?;
    }
    wait_ports_closed(env, &old_ports)?;
    journal.set(work, SwitchStep::Stopped)?;
    // A package or log may have changed while the copy was built or Tomcat
    // was stopping: refuse before moving the live folder.
    g.prepared.marker.verify_source(root)?;

    // Swap.
    crate::jobs::report_progress("Swapping in the new Tomcat");
    crate::component_swap::rename_with_retry(&tomcat, &journal.previous_dir, RENAME_TIMEOUT)?;
    journal.set(work, SwitchStep::OldMovedAside)?;
    crate::component_swap::rename_with_retry(&journal.incoming_dir, &tomcat, RENAME_TIMEOUT)?;
    journal.set(work, SwitchStep::Swapped)?;

    // Line change: root files, then the service.
    if !g.edits.is_empty() {
        crate::jobs::report_progress("Updating the XAMPP files that name Tomcat's program");
        progress.root_file_changes = root_files::apply(root, &g.edits)?;
        journal.set(work, SwitchStep::RootFilesChanged)?;
    }
    if let (Some(plan), Some(snapshot)) = (&journal.service_plan.clone(), &journal.service.clone())
    {
        crate::jobs::report_progress(&format!(
            "Pointing the {} service at the new Tomcat",
            snapshot.name
        ));
        env.services().set_image_and_display(
            &snapshot.name,
            &plan.image_path,
            &plan.display_name,
        )?;
        progress.service_changes.push(format!(
            "{}: command line {} -> {}; display name \"{}\" -> \"{}\"",
            snapshot.name,
            snapshot.image_path,
            plan.image_path,
            snapshot.display_name,
            plan.display_name
        ));
        if let Some(options9) = &plan.options9 {
            env.procrun().set_options9(&snapshot.name, Some(options9))?;
            progress.service_changes.push(format!(
                "{}: Java 9 options (Options9) added: {}",
                snapshot.name,
                options9.join(" ")
            ));
        }
        journal.set(work, SwitchStep::ServiceChanged)?;
    }

    // Start and check.
    let new_ports = watch::read_ports(&tomcat).unwrap_or_default();
    match (g.mode, journal.service_name().map(str::to_owned)) {
        (RunMode::Service, Some(name)) if g.was_running => {
            crate::jobs::report_progress(&format!("Starting the {name} service"));
            env.services().start(&name)?;
            if let Some(http) = new_ports.http.first() {
                if !poll(env, START_WAIT, || env.port_answers(*http)) {
                    return Err(MigrateError::GateBlocked(format!(
                        "the new Tomcat didn't answer on port {http} within {} seconds",
                        START_WAIT.as_secs()
                    )));
                }
            }
            journal.set(work, SwitchStep::TomcatStarted)?;
            crate::jobs::report_progress("Checking the pages after the switch");
            let urls = watch::urls(root);
            let mut last = Vec::new();
            for attempt in 1..=POST_START_ATTEMPTS {
                progress.after = watch::take(env, &urls);
                last = watch::regressions(&progress.baseline, &progress.after);
                if last.is_empty() {
                    break;
                }
                if attempt < POST_START_ATTEMPTS {
                    env.pause(POST_START_DELAY);
                }
            }
            progress.regressions = last.clone();
            let (severe, _, _) = super::test_instance::scan_logs(&tomcat.join("logs"));
            if !severe.is_empty() {
                progress.warnings.push(format!(
                    "The new Tomcat logged {}; the first: {}",
                    crate::plural(severe.len(), "SEVERE line"),
                    severe[0]
                ));
            }
            if !last.is_empty() {
                return Err(MigrateError::GateBlocked(format!(
                    "pages that loaded before the switch fail now: {}",
                    last.join("; ")
                )));
            }
        }
        (RunMode::Service, _) => {
            progress.warnings.push(
                "The Tomcat service wasn't running, so it wasn't started and the new Tomcat wasn't checked; start it and check your pages."
                    .into(),
            );
            journal.set(work, SwitchStep::TomcatStarted)?;
        }
        (RunMode::ControlPanel, _) => {
            let verification = verification_start(env, g, &new_ports, progress)?;
            journal.set(work, SwitchStep::TomcatStarted)?;
            if let Some(v) = verification {
                let first = v.probes.first().cloned();
                let failed = !first.as_ref().is_some_and(Probe::passes);
                let severe = v.severe.clone();
                progress.verification = Some(v);
                if failed {
                    return Err(MigrateError::GateBlocked(format!(
                        "the new Tomcat started, but its front page didn't answer: {}",
                        first.map_or("no page was checked".into(), |p| format!(
                            "{} {}",
                            p.url,
                            p.describe()
                        ))
                    )));
                }
                if !severe.is_empty() {
                    return Err(MigrateError::GateBlocked(format!(
                        "the new Tomcat logged {} while starting; the first: {}",
                        crate::plural(severe.len(), "SEVERE line"),
                        severe[0]
                    )));
                }
            }
        }
    }
    Ok(())
}

fn wait_ports_closed(env: &dyn Env, ports: &watch::ServerPorts) -> Result<()> {
    let mut all: Vec<u16> = ports.http.clone();
    all.extend(ports.shutdown.as_ref().map(|(p, _)| *p));
    for port in all {
        if !poll(env, STOP_WAIT, || !env.port_answers(port)) {
            let holder =
                crate::ports::port_holder(port).unwrap_or_else(|| "an unknown program".into());
            return Err(MigrateError::GateBlocked(format!(
                "After Tomcat was stopped, {}",
                crate::ports::port_in_use_message(port, &holder)
            )));
        }
    }
    Ok(())
}

/// With no service: starts the new Tomcat once on its own ports, asks for its
/// pages, and stops it again. `None` when it couldn't be started and the
/// reason is only a warning.
fn verification_start(
    env: &dyn Env,
    g: &Gathered,
    ports: &watch::ServerPorts,
    progress: &mut Progress,
) -> Result<Option<Verification>> {
    let tomcat = g.root.join("tomcat");
    let Some(http) = ports.http.first().copied() else {
        progress.warnings.push(
            "server.xml has no HTTP connector, so the new Tomcat wasn't test-started.".into(),
        );
        return Ok(None);
    };
    let mut ports_to_use: Vec<u16> = ports.http.clone();
    ports_to_use.extend(ports.ajp.iter().copied());
    ports_to_use.extend(ports.shutdown.as_ref().map(|(p, _)| *p));
    if let Some(port) = ports_to_use.iter().copied().find(|p| env.port_answers(*p)) {
        let holder = crate::ports::port_holder(port).unwrap_or_else(|| "an unknown program".into());
        progress.warnings.push(format!(
            "{}; the new Tomcat wasn't test-started. Start it from the Control Panel and check it.",
            crate::ports::port_in_use_message(port, &holder)
        ));
        return Ok(None);
    }
    let Some((java, feature)) = g.java.clone() else {
        progress.warnings.push(
            "No Java was found for Tomcat, so the new Tomcat wasn't test-started; start it from the Control Panel and check it."
                .into(),
        );
        return Ok(None);
    };
    crate::jobs::report_progress(
        "Starting the new Tomcat once to check it (it is stopped again afterwards)",
    );
    let mut owned = env.start_owned(&OwnedStart {
        java,
        java_feature: feature,
        home: tomcat.clone(),
    })?;
    let mut verification = Verification {
        started: true,
        http_port: Some(http),
        ..Verification::default()
    };
    let mut early_exit = None;
    let up = poll(env, START_WAIT, || {
        if let Some(why) = owned.exited() {
            early_exit = Some(why);
            return true;
        }
        env.port_answers(http)
    });
    let outcome = if let Some(why) = early_exit {
        Err(MigrateError::GateBlocked(format!(
            "the new Tomcat stopped by itself ({why}) before it answered"
        )))
    } else if !up {
        Err(MigrateError::GateBlocked(format!(
            "the new Tomcat didn't answer on port {http} within {} seconds",
            START_WAIT.as_secs()
        )))
    } else {
        verification.probes = watch::take(env, &watch::tomcat_urls(&tomcat));
        Ok(())
    };
    // Stopped again either way: it's the Control Panel's Tomcat to start.
    let (shutdown_port, command) = match &ports.shutdown {
        Some((p, c)) => (Some(*p), c.clone()),
        None => (None, "SHUTDOWN".to_owned()),
    };
    let stopped = owned.shutdown(shutdown_port, &command, SHUTDOWN_GRACE);
    let closed = poll(env, SHUTDOWN_GRACE, || !env.port_answers(http));
    drop(owned);
    let (severe, _, _) = super::test_instance::scan_logs(&tomcat.join("logs"));
    verification.severe = severe;
    outcome?;
    stopped?;
    if !closed {
        progress.warnings.push(format!(
            "The test copy of Tomcat still answers on port {http}; stop it from Task Manager (java.exe) before starting Tomcat."
        ));
    }
    Ok(Some(verification))
}

// ---- rollback ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Disk {
    /// `tomcat` is the old Tomcat and the previous folder is absent.
    OldInPlace,
    /// `tomcat` is the new Tomcat and the previous folder holds the old one.
    NewInPlace,
    /// The first rename happened, the second didn't.
    HalfSwapped,
}

#[derive(Debug, Serialize, Clone)]
pub struct RollbackReport {
    pub from_version: String,
    pub to_version: String,
    pub restored: Vec<String>,
    pub failed_dir: Option<PathBuf>,
    pub service_started: bool,
}

fn classify_disk(journal: &SwitchJournal) -> Result<Disk> {
    let root = &journal.xampp_root;
    let tomcat = root.join("tomcat");
    crate::component_swap::restore_set_aside(&journal.previous_dir)?;
    let live = tomcat.is_dir().then(|| installed_version(root));
    let previous = journal.previous_dir.is_dir();
    let unknown = |what: &str| {
        MigrateError::GateBlocked(format!(
            "can't tell which Tomcat {what}: the tomcat folder, {} and {} don't match any step of this update. \
             Nothing was changed. Put the Tomcat {} folder back at {} by hand, then run the rollback again",
            journal.previous_dir.display(),
            journal.incoming_dir.display(),
            journal.from_version,
            tomcat.display()
        ))
    };
    if previous {
        let held = installed_version_in(&journal.previous_dir);
        if held.as_deref() != Some(journal.from_version.as_str()) {
            return Err(MigrateError::GateBlocked(format!(
                "{} should hold Tomcat {} but holds {}; nothing was changed. Preserve it and put the right Tomcat back by hand",
                journal.previous_dir.display(),
                journal.from_version,
                held.as_deref().unwrap_or("something else")
            )));
        }
    }
    match (live, previous) {
        (Some(Some(v)), false) if v == journal.from_version => Ok(Disk::OldInPlace),
        (Some(Some(v)), true) if v == journal.to_version => Ok(Disk::NewInPlace),
        (None, true) => Ok(Disk::HalfSwapped),
        (Some(_), _) | (None, false) => Err(unknown("is in place")),
    }
}

fn installed_version_in(folder: &Path) -> Option<String> {
    crate::extra_components::tomcat_version(folder)
}

/// What the service has to be put back to, decided before anything stops.
fn plan_service_restore(env: &dyn Env, journal: &SwitchJournal) -> Result<(bool, bool)> {
    let (Some(snapshot), Some(plan)) = (&journal.service, &journal.service_plan) else {
        return Ok((false, false));
    };
    let config = env.services().config(&snapshot.name)?;
    let config_back = if config.image_path == snapshot.image_path
        && config.display_name == snapshot.display_name
    {
        false
    } else if config.image_path == plan.image_path && config.display_name == plan.display_name {
        true
    } else {
        return Err(MigrateError::GateBlocked(format!(
            "the {} service's command line or name was changed by something else since the update; rolling back \
             would overwrite that, so nothing was rolled back. Set it to {} by hand, then roll back again",
            snapshot.name, snapshot.image_path
        )));
    };
    let options_back = match &plan.options9 {
        None => false,
        Some(written) => match env.procrun().options9(&snapshot.name)? {
            None => false,
            Some(now) if &now == written => true,
            Some(_) => {
                return Err(MigrateError::GateBlocked(format!(
                    "the {} service's Java options were changed by something else since the update; nothing was rolled back",
                    snapshot.name
                )))
            }
        },
    };
    Ok((config_back, options_back))
}

/// Puts the previous Tomcat back, whatever step the journal reached,
/// judging by what is on disk and not by the journal alone. Everything that
/// can refuse is checked before anything is stopped. Nothing is deleted: the
/// new folder is moved aside. `automatic`: a switch rolling itself back.
pub fn rollback_with(
    env: &dyn Env,
    journal: &mut SwitchJournal,
    work: &Path,
    automatic: bool,
) -> Result<RollbackReport> {
    crate::jobs::uncancellable(|| rollback_steps(env, journal, work, automatic))
}

fn rollback_steps(
    env: &dyn Env,
    journal: &mut SwitchJournal,
    work: &Path,
    automatic: bool,
) -> Result<RollbackReport> {
    let root = journal.xampp_root.clone();
    let tomcat = root.join("tomcat");
    let refuse_note = if automatic {
        ""
    } else {
        "nothing was stopped or rolled back: "
    };
    let with_note = |e: MigrateError| match e {
        MigrateError::GateBlocked(m) if !automatic => {
            MigrateError::GateBlocked(format!("{refuse_note}{m}"))
        }
        other => other,
    };

    // 1. Decide, before anything changes.
    let disk = classify_disk(journal).map_err(with_note)?;
    for backup in &journal.root_files {
        root_files::plan_restore(&root, backup).map_err(with_note)?;
    }
    let (config_back, options_back) = plan_service_restore(env, journal).map_err(with_note)?;
    let ports = watch::read_ports(&tomcat).unwrap_or_default();
    let service = journal.service_name().map(str::to_owned);
    let moves_folders = disk != Disk::OldInPlace;
    let needs_stop = moves_folders || config_back || options_back;
    if journal.mode == RunMode::ControlPanel && needs_stop {
        // Not ours to end: the verification copy is gone, so anything
        // answering is a Tomcat the person started.
        let mut answering = ports.http.clone();
        answering.extend(ports.shutdown.as_ref().map(|(p, _)| *p));
        if let Some(p) = answering.into_iter().find(|p| env.port_answers(*p)) {
            return Err(MigrateError::GateBlocked(format!(
                "{refuse_note}Tomcat is running (something answers on port {p}). Stop it from the XAMPP \
                 Control Panel, then run the rollback again; XAMPP Toolbox doesn't end programs it didn't start"
            )));
        }
    }

    // 2. Stop the service.
    if let (RunMode::Service, Some(name), true) = (journal.mode, service.as_deref(), needs_stop) {
        if env.services().query(name)?.running {
            crate::jobs::report_progress(&format!("Rolling back: stopping the {name} service"));
            env.services().stop(name)?;
        }
        wait_ports_closed(env, &ports)?;
    }

    // 3. Folders.
    let mut restored = Vec::new();
    let mut failed_dir = journal.failed_dir.clone();
    let aside =
        |journal: &mut SwitchJournal, from: &Path, restored: &mut Vec<String>| -> Result<()> {
            let dest = journal
                .failed_dir
                .clone()
                .filter(|d| !d.exists())
                .unwrap_or_else(|| failed_dir_name(&root, &journal.to_version));
            journal.failed_dir = Some(dest.clone());
            journal.save(work)?;
            crate::component_swap::rename_with_retry(from, &dest, RENAME_TIMEOUT)?;
            restored.push(format!(
                "moved {} aside to {}",
                from.display(),
                dest.display()
            ));
            Ok(())
        };
    match disk {
        Disk::NewInPlace => {
            aside(journal, &tomcat, &mut restored)?;
            crate::component_swap::rename_with_retry(&journal.previous_dir, &tomcat, RENAME_TIMEOUT).map_err(|e| {
                MigrateError::Other(format!(
                    "{e}. Manual recovery: rename {} to {}, then start Tomcat; do not create an empty tomcat folder",
                    journal.previous_dir.display(),
                    tomcat.display()
                ))
            })?;
            restored.push(format!(
                "Tomcat {} is back in {}",
                journal.from_version,
                tomcat.display()
            ));
        }
        Disk::HalfSwapped => {
            crate::component_swap::rename_with_retry(&journal.previous_dir, &tomcat, RENAME_TIMEOUT).map_err(|e| {
                MigrateError::Other(format!(
                    "{e}. Manual recovery: rename {} to {}, then start Tomcat; do not create an empty tomcat folder",
                    journal.previous_dir.display(),
                    tomcat.display()
                ))
            })?;
            restored.push(format!(
                "Tomcat {} is back in {}",
                journal.from_version,
                tomcat.display()
            ));
        }
        Disk::OldInPlace => {}
    }
    // An incoming copy that was never swapped in is moved aside, not deleted.
    if journal.incoming_dir.is_dir() && disk != Disk::NewInPlace {
        let incoming = journal.incoming_dir.clone();
        aside(journal, &incoming, &mut restored)?;
    }
    failed_dir = journal.failed_dir.clone().or(failed_dir);
    if installed_version(&root).as_deref() != Some(journal.from_version.as_str()) {
        return Err(MigrateError::GateBlocked(format!(
            "after rolling back, {} doesn't hold Tomcat {}; put the previous Tomcat back by hand",
            tomcat.display(),
            journal.from_version
        )));
    }

    // 4. The service and the root files, as they were.
    if let (Some(snapshot), true) = (&journal.service.clone(), config_back) {
        env.services().set_image_and_display(
            &snapshot.name,
            &snapshot.image_path,
            &snapshot.display_name,
        )?;
        restored.push(format!(
            "the {} service's command line and display name are back to what they were",
            snapshot.name
        ));
    }
    if let (Some(snapshot), true) = (&journal.service.clone(), options_back) {
        env.procrun()
            .set_options9(&snapshot.name, snapshot.options9.as_deref())?;
        restored.push(format!(
            "the {} service's Java 9 options are back to what they were",
            snapshot.name
        ));
    }
    for name in root_files::restore(&root, &journal.root_files)? {
        restored.push(format!("{name} is back to its original bytes"));
    }

    // 5. Start the service again if it was running, and check it answers.
    let mut service_started = false;
    if let (RunMode::Service, Some(name), true) =
        (journal.mode, service.as_deref(), journal.was_running)
    {
        if !env.services().query(name)?.running {
            crate::jobs::report_progress(&format!("Rolling back: starting the {name} service"));
            env.services().start(name).map_err(|e| {
                MigrateError::GateBlocked(crate::failure_logs::append(&format!(
                    "the previous Tomcat is back, but the {name} service didn't start ({e}); start it from Services, \
                     then run the rollback again to close the update"
                ), &root, &[crate::failure_logs::Server::Tomcat]))
            })?;
            service_started = true;
        }
        let ports = watch::read_ports(&tomcat).unwrap_or_default();
        if let Some(http) = ports.http.first() {
            if !poll(env, START_WAIT, || env.port_answers(*http)) {
                return Err(MigrateError::GateBlocked(crate::failure_logs::append(&format!(
                    "the previous Tomcat is back and the {name} service started, but nothing answers on port {http} yet; \
                     check it, then run the rollback again to close the update"
                ), &root, &[crate::failure_logs::Server::Tomcat])));
            }
            let root_page = format!("http://127.0.0.1:{http}/");
            let answer = env.http_get(&root_page);
            if !answer.status.is_some_and(|s| (200..400).contains(&s)) {
                restored.push(crate::failure_logs::append(
                    &format!(
                        "warning: {root_page} didn't answer 2xx/3xx after the rollback ({:?})",
                        answer.status
                    ),
                    &root,
                    &[crate::failure_logs::Server::Tomcat],
                ));
            }
        }
    }
    journal.message = Some(match &failed_dir {
        Some(d) => format!("Rolled back. The new Tomcat is kept in {}.", d.display()),
        None => "Rolled back.".into(),
    });
    journal.set(work, SwitchStep::RolledBack)?;
    Ok(RollbackReport {
        from_version: journal.from_version.clone(),
        to_version: journal.to_version.clone(),
        restored,
        failed_dir,
        service_started,
    })
}

fn load_open(work: &Path, root: &Path, what: &str) -> Result<SwitchJournal> {
    let journal = load_journal(work)?
        .filter(SwitchJournal::is_open)
        .ok_or_else(|| MigrateError::GateBlocked(format!("there's no Tomcat update to {what}")))?;
    if crate::safety_io::normalized(&journal.xampp_root)? != crate::safety_io::normalized(root)? {
        return Err(MigrateError::GateBlocked(format!(
            "the Tomcat update in progress is for {}, not {}",
            journal.xampp_root.display(),
            root.display()
        )));
    }
    Ok(journal)
}

/// `tomcat rollback`: put the previous Tomcat back after a switch (finished
/// or not). Also how an interrupted switch is recovered.
pub fn rollback(
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
) -> Result<SwitchJournal> {
    rollback_on(
        &LiveEnv::new(),
        xampp_root,
        work_root,
        typed_root,
        allow_production_writes,
    )
    .map(|(j, _)| j)
}

pub fn rollback_on(
    env: &dyn Env,
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
) -> Result<(SwitchJournal, RollbackReport)> {
    let root = crate::component_swap::recovery_root(
        xampp_root,
        work_root,
        crate::component_swap::Component::Tomcat,
    )?;
    authorize(
        &root,
        typed_root,
        allow_production_writes,
        "Rolling back Tomcat",
    )?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work =
        crate::work_root_guard::assert_independent_work_root_access(work_root, "roll back Tomcat")?;
    let mut journal = load_open(work_root, &root, "roll back")?;
    env.require_elevated("Rolling back Tomcat")?;
    let report = rollback_with(env, &mut journal, work_root, false)?;
    Ok((journal, report))
}

#[derive(Debug, Clone, Serialize)]
pub struct RecoverReport {
    /// "rolled_back" or "kept".
    pub action: &'static str,
    pub message: String,
    pub rollback: Option<RollbackReport>,
}

/// `tomcat recover`: finishes an interrupted update. One that had switched
/// (and only needs finalizing) is kept: the service is checked and started if
/// it should run. Any other step is rolled back, judging by what's on disk.
pub fn recover_on(
    env: &dyn Env,
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
) -> Result<RecoverReport> {
    let root = crate::component_swap::recovery_root(
        xampp_root,
        work_root,
        crate::component_swap::Component::Tomcat,
    )?;
    authorize(
        &root,
        typed_root,
        allow_production_writes,
        "Recovering Tomcat",
    )?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work =
        crate::work_root_guard::assert_independent_work_root_access(work_root, "recover Tomcat")?;
    let mut journal = load_open(work_root, &root, "recover")?;
    env.require_elevated("Recovering Tomcat")?;
    if journal.step != SwitchStep::Switched {
        let report = rollback_with(env, &mut journal, work_root, false)?;
        return Ok(RecoverReport {
            action: "rolled_back",
            message: format!(
                "The update to Tomcat {} didn't finish; Tomcat {} is back.",
                journal.to_version, journal.from_version
            ),
            rollback: Some(report),
        });
    }
    // Switched: the new Tomcat must be what's in place, with the service
    // pointing at it.
    if installed_version(&root).as_deref() != Some(journal.to_version.as_str()) {
        return Err(MigrateError::GateBlocked(format!(
            "the update is recorded as switched, but {} doesn't hold Tomcat {}; run `tomcat rollback` to put Tomcat {} back",
            root.join("tomcat").display(),
            journal.to_version,
            journal.from_version
        )));
    }
    if let (Some(snapshot), Some(plan)) = (&journal.service, &journal.service_plan) {
        let config = env.services().config(&snapshot.name)?;
        if config.image_path != plan.image_path {
            return Err(MigrateError::GateBlocked(format!(
                "the {} service points at {}, not the new Tomcat's program; run `tomcat rollback`, or repoint the service by hand",
                snapshot.name, config.image_path
            )));
        }
    }
    let mut message = format!("Tomcat {} is in place.", journal.to_version);
    if let (RunMode::Service, Some(name), true) = (
        journal.mode,
        journal.service_name().map(str::to_owned),
        journal.was_running,
    ) {
        if !env.services().query(&name)?.running {
            env.services().start(&name)?;
            message.push_str(&format!(" The {name} service was started."));
        }
    }
    Ok(RecoverReport {
        action: "kept",
        message,
        rollback: None,
    })
}

pub fn recover(
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
) -> Result<RecoverReport> {
    recover_on(
        &LiveEnv::new(),
        xampp_root,
        work_root,
        typed_root,
        allow_production_writes,
    )
}

// ---- finalize ------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct FinalizeReport {
    pub deleted: Vec<PathBuf>,
    pub kept: Vec<PathBuf>,
    pub journal_archived_to: PathBuf,
}

/// Ends an update (switched or rolled back): archives the journal to
/// `reports\`. With `delete_old`, deletes the previous Tomcat after a
/// switch; a failed folder from a rollback is never deleted.
pub fn finalize(
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_path: Option<&str>,
    delete_old: bool,
    allow_production_writes: bool,
) -> Result<FinalizeReport> {
    let root = resolve(xampp_root)?;
    crate::safety_io::separate(&root, work_root)?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::work_root_guard::assert_independent_work_root_access(
        work_root,
        "finalize the Tomcat update",
    )?;
    if delete_old {
        crate::component_swap::authorize_retained_delete(
            &root,
            typed_path,
            allow_production_writes,
            "Tomcat",
        )?;
    }
    let journal = load_journal(work_root)?
        .ok_or_else(|| MigrateError::GateBlocked("there's no Tomcat update to finalize".into()))?;
    if crate::safety_io::normalized(&journal.xampp_root)? != crate::safety_io::normalized(&root)? {
        return Err(MigrateError::GateBlocked(
            "the Tomcat journal belongs to a different XAMPP installation; nothing was finalized"
                .into(),
        ));
    }
    if !matches!(journal.step, SwitchStep::Switched | SwitchStep::RolledBack) {
        return Err(MigrateError::GateBlocked(
            "the Tomcat switch didn't finish; roll it back (`tomcat rollback`) before finalizing"
                .into(),
        ));
    }
    let expected = if journal.step == SwitchStep::Switched {
        &journal.to_version
    } else {
        &journal.from_version
    };
    if installed_version(&root).as_deref() != Some(expected.as_str()) {
        return Err(MigrateError::GateBlocked(format!(
            "could not verify Tomcat {expected} in {}; preserve the recovery folders and restore the recorded Tomcat before finalizing",
            root.join("tomcat").display()
        )));
    }
    let retained = match journal.step {
        SwitchStep::Switched => Some(journal.previous_dir.clone()),
        _ => journal.failed_dir.clone(),
    };
    let mut deleted = Vec::new();
    let mut kept = Vec::new();
    let mut set_aside = None;
    if let Some(dir) = retained.filter(|d| d.exists()) {
        let inside = dir.parent().is_some_and(|p| {
            crate::safety_io::normalized(p).ok() == crate::safety_io::normalized(&root).ok()
        });
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        // Only the previous folder of a finished switch is ever deleted.
        let ours = journal.step == SwitchStep::Switched && name.starts_with(PREVIOUS_PREFIX);
        if delete_old && inside && ours {
            set_aside = Some(crate::component_swap::set_aside_for_deletion(&dir)?);
            deleted.push(dir);
        } else {
            kept.push(dir);
        }
    }
    let reports = work_root.join("reports");
    let archived = reports.join(format!(
        "tomcat-update-journal-{}-{:016x}.json",
        Utc::now().format("%Y%m%d-%H%M%S%.9f"),
        rand::random::<u64>()
    ));
    crate::component_swap::close_then_delete(set_aside, || {
        std::fs::create_dir_all(&reports)?;
        crate::component_swap::rename_with_retry(
            &journal_path(work_root),
            &archived,
            crate::component_swap::JOURNAL_CLOSE_TIMEOUT,
        )?;
        Ok(())
    })?;
    Ok(FinalizeReport {
        deleted,
        kept,
        journal_archived_to: archived,
    })
}

// ---- status ----------------------------------------------------------------------

/// What the GUI and `tomcat status` need: an update that's unfinished or
/// waiting to be finalized, and prepared versions ready to switch to.
#[derive(Debug, Clone, Serialize)]
pub struct TomcatUpdateStatus {
    pub xampp_root: Option<PathBuf>,
    pub error: Option<String>,
    pub current_version: Option<String>,
    /// Where the current Tomcat goes on a switch.
    pub previous_dir: Option<PathBuf>,
    pub journal: Option<SwitchJournal>,
    pub journal_unreadable: bool,
    pub ready_to_switch: Vec<String>,
}

pub fn update_status(xampp_root: Option<&Path>, work_root: &Path) -> TomcatUpdateStatus {
    let (journal, error) = match load_journal(work_root) {
        Ok(journal) => (journal, None),
        Err(e) => (None, Some(e.to_string())),
    };
    let mut status = TomcatUpdateStatus {
        xampp_root: None,
        journal_unreadable: error.is_some(),
        error,
        current_version: None,
        previous_dir: None,
        journal,
        ready_to_switch: Vec::new(),
    };
    let root = match crate::component_swap::recovery_root(
        xampp_root,
        work_root,
        crate::component_swap::Component::Tomcat,
    )
    .or_else(|_| resolve(xampp_root))
    {
        Ok(root) => root,
        Err(e) => {
            status.error.get_or_insert(e.to_string());
            return status;
        }
    };
    if let Some(current) = installed_version(&root) {
        if let Ok(path) = next_previous_dir(&root, &current) {
            status.previous_dir = Some(path);
        }
        let mut ready: Vec<String> = std::fs::read_dir(prepare::prepared_root(work_root))
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .strip_suffix(".prepared.json")
                            .map(str::to_owned)
                    })
                    .filter(|v| check_prepared(work_root, &root, v, &current).is_ok())
                    .collect()
            })
            .unwrap_or_default();
        ready.sort_by_key(|v| std::cmp::Reverse(version_numbers(v).ok()));
        status.ready_to_switch = ready;
        status.current_version = Some(current);
    }
    status.xampp_root = Some(root);
    status
}

#[cfg(test)]
#[path = "switch_tests.rs"]
mod switch_tests;
