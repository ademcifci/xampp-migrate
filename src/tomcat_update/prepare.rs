//! Prepare a pinned Tomcat release to replace XAMPP's (B3,
//! docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §5). Production is only read:
//! everything is written under the work folder.
//!
//! - `tomcat-prepared\<version>`: the new Tomcat with the user's `conf\`,
//!   own web apps and XAMPP's scripts. This is what the switch (B4) copies to
//!   `<xampp>\tomcat-incoming-<version>` and renames into place, the way the
//!   PHP switch does; the prepare itself never writes beside the install.
//!   Its marker, `tomcat-prepared\<version>.prepared.json`, sits next to it,
//!   never inside it, and is written last, so a cancelled or failed prepare
//!   leaves nothing that looks ready.
//! - `tomcat-test\<version>`: the test instance's base, removed afterwards
//!   (see `test_instance`).
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::inventory::{self, TomcatCheck};
use super::release::{self, Net, TomcatExtract, TomcatRelease};
use super::server_xml;
use super::test_instance::{self, TestContext, TestOutcome};
use crate::component_version::ComponentVersion;
use crate::error::{MigrateError, Result};
use crate::php_update::prepare::copy_tree;

pub const PREPARED_DIR: &str = "tomcat-prepared";
const TEST_DIR: &str = "tomcat-test";
const TEST_LOGS_DIR: &str = "tomcat-test-logs";
const CONFIGTEST_TIMEOUT: Duration = Duration::from_secs(120);
const RENAME_TIMEOUT: Duration = Duration::from_secs(30);

/// XAMPP's own scripts at the top of `tomcat\`.
const SCRIPTS: [&str; 4] = [
    "catalina_start.bat",
    "catalina_stop.bat",
    "tomcat_service_install.bat",
    "tomcat_service_uninstall.bat",
];
const INSTALL_SCRIPT: &str = "tomcat_service_install.bat";
/// The web apps Tomcat ships besides `ROOT`.
const STOCK_APPS: [&str; 4] = ["docs", "examples", "host-manager", "manager"];
/// Folders that are handled by their own rule.
const HANDLED_TOP: [&str; 7] = ["bin", "lib", "conf", "webapps", "logs", "temp", "work"];
/// Files of the old `conf\` a line change carries.
const CARRIED_CONF: [&str; 3] = ["server.xml", "tomcat-users.xml", "context.xml"];

// ---- report ----------------------------------------------------------------

/// Where one own web app goes in the prepared Tomcat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnApp {
    pub name: String,
    /// What is copied, relative to the destination folder (`blog`,
    /// `blog.war`).
    pub entries: Vec<String>,
    /// `webapps` or `webapps-javaee`.
    pub destination: String,
    pub note: Option<String>,
}

/// Which `server.xml` the prepared Tomcat has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerXmlMode {
    /// Your own, as it was.
    Carried,
    /// The new build's own, with your ports and AJP connector applied.
    NewWithOldPorts,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConfigTestSummary {
    pub java: String,
    pub exit_code: Option<i32>,
    pub severe: Vec<String>,
    pub warnings: Vec<String>,
    /// The run itself failed (couldn't start, timed out).
    pub error: Option<String>,
    pub output_tail: Vec<String>,
}

impl ConfigTestSummary {
    pub fn ok(&self) -> bool {
        self.error.is_none() && self.severe.is_empty() && self.exit_code.is_none_or(|c| c == 0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TomcatPrepareReport {
    pub created_at: DateTime<Utc>,
    pub xampp_root: PathBuf,
    pub from_version: String,
    pub target_version: String,
    pub line_change: bool,
    pub javax_conversion: bool,
    pub prepared_dir: PathBuf,
    /// What was taken over from the old Tomcat folder.
    pub carried: Vec<String>,
    /// `conf\` files that are now the new build's defaults.
    pub replaced_conf: Vec<String>,
    pub own_apps: Vec<OwnApp>,
    /// Old items that weren't carried and need a look.
    pub review: Vec<String>,
    pub server_xml_mode: ServerXmlMode,
    /// The service name rewrite in `tomcat_service_install.bat`, if made.
    pub service_script_note: Option<String>,
    pub java: Option<String>,
    pub configtest: Option<ConfigTestSummary>,
    pub test: Option<TestOutcome>,
    /// Said when the own web apps weren't run in the test.
    pub own_apps_not_run_note: Option<String>,
    pub deploy_own_apps: bool,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
    pub ready: bool,
    pub report_path: Option<PathBuf>,
}

// ---- log parsing -------------------------------------------------------------

/// SEVERE and WARNING entries of Tomcat's console or log output, as whole
/// lines. Both the one-line format (`27-Nov-2026 10:00:00.000 SEVERE [main]
/// ...`) and Java's two-line `SEVERE: message` are read.
pub fn parse_log(text: &str) -> (Vec<String>, Vec<String>) {
    let one_line =
        regex::Regex::new(r"^\S+ \d{2}:\d{2}:\d{2}[.,]?\d*\s+(SEVERE|WARNING)\b").unwrap();
    let two_line = regex::Regex::new(r"^(SEVERE|WARNING): ").unwrap();
    let mut severe = Vec::new();
    let mut warnings = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        let level = one_line
            .captures(line)
            .or_else(|| two_line.captures(line))
            .map(|c| c[1].to_owned());
        match level.as_deref() {
            Some("SEVERE") => severe.push(line.to_owned()),
            Some("WARNING") => warnings.push(line.to_owned()),
            _ => {}
        }
    }
    (severe, warnings)
}

fn summarize(java: &Path, raw: &std::result::Result<RawRun, String>) -> ConfigTestSummary {
    let mut s = ConfigTestSummary {
        java: java.display().to_string(),
        ..Default::default()
    };
    match raw {
        Err(e) => s.error = Some(e.clone()),
        Ok(run) => {
            s.exit_code = run.exit_code;
            let (severe, warnings) = parse_log(&run.output);
            s.severe = severe;
            s.warnings = warnings;
            let lines: Vec<&str> = run.output.lines().collect();
            s.output_tail = lines
                .iter()
                .skip(lines.len().saturating_sub(15))
                .map(|l| l.to_string())
                .collect();
        }
    }
    s
}

// ---- running Java ------------------------------------------------------------

/// What `java ... Bootstrap configtest` printed.
#[derive(Debug, Clone)]
pub struct RawRun {
    pub exit_code: Option<i32>,
    /// Standard output, then standard error.
    pub output: String,
}

/// Everything that starts a program, so tests can answer without Java.
pub trait Runner {
    /// `Err(Cancelled)` when the job was cancelled; `Err(Other)` when the
    /// run couldn't be made or timed out.
    fn configtest(
        &self,
        java: &Path,
        feature: Option<u32>,
        home: &Path,
        base: &Path,
    ) -> Result<RawRun>;
    fn test_instance(&self, ctx: &TestContext) -> Result<TestOutcome>;
}

pub struct LiveRunner;

impl Runner for LiveRunner {
    fn configtest(
        &self,
        java: &Path,
        feature: Option<u32>,
        home: &Path,
        base: &Path,
    ) -> Result<RawRun> {
        let mut cmd = test_instance::bootstrap_command(java, feature, home, base, "configtest");
        match crate::platform::output_with_timeout(&mut cmd, CONFIGTEST_TIMEOUT) {
            Ok(o) => {
                let mut output = String::from_utf8_lossy(&o.stdout).into_owned();
                output.push('\n');
                output.push_str(&String::from_utf8_lossy(&o.stderr));
                Ok(RawRun {
                    exit_code: o.status.code(),
                    output,
                })
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Err(MigrateError::Cancelled),
            Err(e) => Err(MigrateError::Other(format!(
                "configtest couldn't run with {}: {e}",
                java.display()
            ))),
        }
    }

    fn test_instance(&self, ctx: &TestContext) -> Result<TestOutcome> {
        test_instance::run_live(ctx, &|p| crate::ports::port_holder(p).is_none())
    }
}

// ---- marker ------------------------------------------------------------------

/// What the switch needs to know about a prepared Tomcat. Written last.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparedMarker {
    pub version: String,
    pub from_version: String,
    pub xampp_root: PathBuf,
    pub ready: bool,
    pub line_change: bool,
    pub javax_conversion: bool,
    pub server_xml_mode: ServerXmlMode,
    pub java: Option<String>,
    pub own_apps: Vec<OwnApp>,
    pub prepared_at: DateTime<Utc>,
    pub report_path: Option<PathBuf>,
    #[serde(default)]
    pub files: Option<crate::file_inventory::FileInventory>,
    /// Fingerprint of the production `tomcat` folder this was built from.
    #[serde(default)]
    pub source: Option<BTreeMap<PathBuf, (u64, String)>>,
}

impl PreparedMarker {
    pub fn verify_files(&self, dir: &Path) -> Result<()> {
        let files = self
            .files
            .as_ref()
            .filter(|f| f.schema_version == 1 && !f.files.is_empty())
            .ok_or_else(|| {
                MigrateError::GateBlocked(
                    "Tomcat was prepared without file hashes; prepare it again".into(),
                )
            })?;
        files.verify(dir).map_err(|_| {
            MigrateError::GateBlocked(
                "the prepared Tomcat's files changed or are incomplete; prepare it again".into(),
            )
        })
    }

    /// Production's `tomcat` folder is still what the prepare saw: its
    /// version, `conf\`, scripts, own web apps and other top-level files.
    pub fn verify_source(&self, root: &Path) -> Result<()> {
        let tomcat = root.join("tomcat");
        let expected = self.source.as_ref().ok_or_else(|| {
            MigrateError::GateBlocked(
                "the Tomcat preparation has no record of the source folder; prepare Tomcat again"
                    .into(),
            )
        })?;
        if crate::extra_components::tomcat_version(&tomcat).as_deref()
            != Some(self.from_version.as_str())
        {
            return Err(MigrateError::GateBlocked(
                "the installed Tomcat's version changed since preparation; prepare Tomcat again"
                    .into(),
            ));
        }
        if &capture_source(&tomcat)? != expected {
            return Err(MigrateError::GateBlocked(
                "your Tomcat's conf, web apps or scripts changed since preparation; prepare Tomcat again so the changes are carried"
                    .into(),
            ));
        }
        Ok(())
    }
}

pub fn prepared_root(work: &Path) -> PathBuf {
    work.join(PREPARED_DIR)
}

pub fn prepared_dir(work: &Path, version: &str) -> PathBuf {
    prepared_root(work).join(version)
}

pub fn marker_path(work: &Path, version: &str) -> PathBuf {
    prepared_root(work).join(format!("{version}.prepared.json"))
}

pub fn load_marker(work: &Path, version: &str) -> Option<PreparedMarker> {
    serde_json::from_slice(&std::fs::read(marker_path(work, version)).ok()?).ok()
}

pub fn report_path(work: &Path) -> PathBuf {
    work.join("reports").join("tomcat-prepare.json")
}

pub fn write_report(report: &TomcatPrepareReport, work: &Path) -> Result<PathBuf> {
    let path = report_path(work);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(report)?)?;
    Ok(path)
}

/// What the Ready panel needs after the app was restarted: the saved prepare
/// report, or why it can't be used.
#[derive(Debug, Clone, Serialize)]
pub struct PreparedReview {
    pub report: Option<TomcatPrepareReport>,
    pub reason: Option<String>,
}

impl PreparedReview {
    fn no(reason: &str) -> Self {
        Self {
            report: None,
            reason: Some(reason.to_owned()),
        }
    }
}

/// The saved prepare report of the most recent prepared Tomcat (or of
/// `version`), only while its marker is still valid: the prepared copy is
/// unchanged, production's Tomcat is what the prepare saw, and the report
/// says ready. A report that can't be read, or lacks something the Ready
/// panel needs, means "prepare it again".
pub fn prepared_review(root: &Path, work: &Path, version: Option<&str>) -> PreparedReview {
    let again = "no prepared version";
    let marker = match version {
        Some(v) => load_marker(work, v),
        None => std::fs::read_dir(prepared_root(work))
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let v = name.strip_suffix(".prepared.json")?.to_owned();
                load_marker(work, &v)
            })
            .max_by_key(|m| m.prepared_at),
    };
    let Some(marker) = marker else {
        return PreparedReview::no(again);
    };
    let same_root = matches!(
        (
            crate::safety_io::normalized(&marker.xampp_root),
            crate::safety_io::normalized(root)
        ),
        (Ok(a), Ok(b)) if a == b
    );
    if !same_root {
        return PreparedReview::no(&format!(
            "Tomcat {} was prepared for another XAMPP folder; prepare it again",
            marker.version
        ));
    }
    if !marker.ready {
        return PreparedReview::no(&format!(
            "Tomcat {} didn't pass prepare; fix the problems and prepare it again",
            marker.version
        ));
    }
    if marker.verify_source(root).is_err() {
        return PreparedReview::no("Tomcat changed since it was prepared; prepare it again");
    }
    if marker
        .verify_files(&prepared_dir(work, &marker.version))
        .is_err()
    {
        return PreparedReview::no("the prepared copy changed; prepare it again");
    }
    let report: Option<TomcatPrepareReport> = std::fs::read(report_path(work))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    match report {
        Some(r)
            if r.ready
                && r.target_version == marker.version
                && r.from_version == marker.from_version
                && r.created_at == marker.prepared_at =>
        {
            PreparedReview {
                report: Some(r),
                reason: None,
            }
        }
        _ => PreparedReview::no("the saved review can't be used; prepare it again"),
    }
}

/// A fingerprint of what a prepare reads from production: everything under
/// `tomcat\` except `bin`, `lib`, the volatile `logs`, `temp` and `work`, and
/// the stock web apps `docs`, `examples`, `host-manager` and `manager`.
pub fn capture_source(tomcat: &Path) -> Result<BTreeMap<PathBuf, (u64, String)>> {
    let mut files = BTreeMap::new();
    let skipped_top = ["bin", "lib", "logs", "temp", "work"];
    let walk = walkdir::WalkDir::new(tomcat)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            let parent_is_webapps = e.depth() == 2
                && e.path()
                    .parent()
                    .and_then(|p| p.file_name())
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("webapps"));
            !(e.depth() == 1 && e.file_type().is_dir() && skipped_top.contains(&name.as_str()))
                && !(parent_is_webapps
                    && (STOCK_APPS.contains(&name.as_str())
                        || STOCK_APPS.iter().any(|s| name == format!("{s}.war"))))
        });
    for entry in walk {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        if entry.path_is_symlink() {
            return Err(MigrateError::GateBlocked(format!(
                "{} is a link; Tomcat can't be prepared with links in it",
                entry.path().display()
            )));
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(tomcat)
            .map_err(|e| MigrateError::Other(e.to_string()))?
            .to_owned();
        let len = entry
            .metadata()
            .map_err(|e| MigrateError::Other(e.to_string()))?
            .len();
        files.insert(rel, (len, crate::hash::sha256_file(entry.path())?));
    }
    Ok(files)
}

// ---- assembling ----------------------------------------------------------------

/// Whether a path under the stock `ROOT` (relative, `/`-separated, lower
/// case) is a file Tomcat's own `ROOT` has.
fn is_stock_root_file(rel: &str) -> bool {
    matches!(
        rel,
        "index.jsp"
            | "tomcat.css"
            | "tomcat.svg"
            | "tomcat.png"
            | "tomcat-power.gif"
            | "favicon.ico"
            | "release-notes.txt"
            | "web-inf/web.xml"
    ) || (!rel.contains('/')
        && (rel.starts_with("asf-logo") || (rel.starts_with("bg-") && rel.ends_with(".png"))))
}

/// Files of an old `ROOT` folder that aren't Tomcat's own. Empty: it is the
/// stock page and gets replaced by the new build's.
pub fn custom_root_files(root_dir: &Path) -> Vec<String> {
    walkdir::WalkDir::new(root_dir)
        .min_depth(1)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| !e.file_type().is_dir())
        .filter_map(|e| {
            let rel = e
                .path()
                .strip_prefix(root_dir)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            (!is_stock_root_file(&rel.to_ascii_lowercase())).then_some(rel)
        })
        .collect()
}

fn lower(name: &std::ffi::OsStr) -> String {
    name.to_string_lossy().to_ascii_lowercase()
}

/// The old `webapps`: own apps by name, with the entries that make them up
/// (`(file name, is a folder)`), and loose files to review.
struct OldWebapps {
    own: BTreeMap<String, Vec<(String, bool)>>,
    review: Vec<String>,
    custom_root: bool,
}

fn scan_old_webapps(webapps: &Path) -> Result<OldWebapps> {
    let mut out = OldWebapps {
        own: BTreeMap::new(),
        review: Vec::new(),
        custom_root: false,
    };
    let Ok(rd) = std::fs::read_dir(webapps) else {
        return Ok(out);
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| lower(&e.file_name()));
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let low = name.to_ascii_lowercase();
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let (app, is_war) = if is_dir {
            (name.clone(), false)
        } else if let Some(stem) = low.strip_suffix(".war") {
            (name[..stem.len()].to_owned(), true)
        } else {
            out.review.push(format!(
                "webapps\\{name} is a loose file, not a web app; it wasn't carried"
            ));
            continue;
        };
        let app_low = app.to_ascii_lowercase();
        if STOCK_APPS.contains(&app_low.as_str()) {
            continue;
        }
        if app_low == "root" {
            if is_dir {
                if custom_root_files(&e.path()).is_empty() {
                    continue; // Tomcat's own page: replaced by the new one
                }
                out.custom_root = true;
            } else {
                out.custom_root = true;
            }
        }
        out.own
            .entry(app)
            .or_default()
            .push((name, is_dir && !is_war));
    }
    Ok(out)
}

fn plan_own_apps(old: &OldWebapps, javax: bool) -> Vec<OwnApp> {
    old.own
        .iter()
        .map(|(name, entries)| {
            if !javax {
                return OwnApp {
                    name: name.clone(),
                    entries: entries.iter().map(|(e, _)| e.clone()).collect(),
                    destination: "webapps".to_owned(),
                    note: None,
                };
            }
            let war = entries.iter().find(|(e, dir)| !dir && e.to_ascii_lowercase().ends_with(".war"));
            let chosen = war.or_else(|| entries.first()).expect("an app has an entry");
            let both = war.is_some() && entries.iter().any(|(_, d)| *d);
            let mut note = "Tomcat converts it from javax to jakarta when it starts; test it after the update."
                .to_owned();
            if both {
                note.push_str(&format!(
                    " Both {} and the folder {name} were found; only the .war is used.",
                    chosen.0
                ));
            }
            OwnApp {
                name: name.clone(),
                entries: vec![chosen.0.clone()],
                destination: "webapps-javaee".to_owned(),
                note: Some(note),
            }
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct Assembly {
    pub carried: Vec<String>,
    pub replaced_conf: Vec<String>,
    pub own_apps: Vec<OwnApp>,
    pub review: Vec<String>,
    pub warnings: Vec<String>,
    pub service_script_note: Option<String>,
}

pub struct AssembleInput<'a> {
    /// Production's `tomcat` folder (read only).
    pub old: &'a Path,
    /// The extracted new build.
    pub new_home: &'a Path,
    /// Where the prepared tree is built (empty or missing).
    pub prepared: &'a Path,
    pub new_version: &'a str,
    pub new_major: u32,
    pub line_change: bool,
    pub javax: bool,
}

fn clear_contents(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            std::fs::remove_dir_all(&p)?;
        } else {
            std::fs::remove_file(&p)?;
        }
    }
    Ok(())
}

fn names_in(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default()
}

/// Rewrites `install TomcatN` to `install Tomcat<major>` in a service
/// script, touching nothing else. `None` when it doesn't name the service
/// that way; otherwise the new bytes and the old name.
pub fn rewrite_service_name(script: &[u8], major: u32) -> Option<(Vec<u8>, String)> {
    let re = regex::bytes::Regex::new(r"(?m)(\binstall[ \t]+)(Tomcat\d*)").unwrap();
    let caps = re.captures(script)?;
    let old = String::from_utf8_lossy(&caps[2]).into_owned();
    let out = re
        .replacen(script, 1, |c: &regex::bytes::Captures| {
            let mut v = c[1].to_vec();
            v.extend_from_slice(format!("Tomcat{major}").as_bytes());
            v
        })
        .into_owned();
    Some((out, old))
}

fn is_tomcat_own_lib(name: &str) -> bool {
    [
        "tomcat",
        "catalina",
        "servlet-api",
        "jsp-api",
        "el-api",
        "annotations-api",
        "jaspic-api",
        "websocket",
        "jasper",
        "ecj",
        "jakarta.",
    ]
    .iter()
    .any(|p| name.starts_with(p))
}

/// Builds the prepared tree. Reads `old`, never writes to it.
pub fn assemble(input: &AssembleInput) -> Result<Assembly> {
    let mut a = Assembly::default();
    let (old, new_home, prepared) = (input.old, input.new_home, input.prepared);
    crate::jobs::report_progress("Copying the new Tomcat");
    copy_tree(new_home, prepared)?;
    for d in ["logs", "temp", "work"] {
        clear_contents(&prepared.join(d))?;
    }

    // conf\
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Carrying your conf folder");
    let old_conf = old.join("conf");
    let new_conf = prepared.join("conf");
    if !input.line_change {
        let new_only: Vec<std::ffi::OsString> = std::fs::read_dir(&new_conf)?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .filter(|n| !old_conf.join(n).exists())
            .collect();
        std::fs::remove_dir_all(&new_conf)?;
        copy_tree(&old_conf, &new_conf)?;
        a.carried
            .push("conf\\ (your whole conf folder, as it is)".to_owned());
        for n in new_only {
            copy_tree(&new_home.join("conf").join(&n), &new_conf.join(&n))?;
            a.carried.push(format!(
                "conf\\{} is new in Tomcat {} and was added next to your files",
                n.to_string_lossy(),
                input.new_version
            ));
        }
    } else {
        let new_names = names_in(&new_conf);
        let mut entries: Vec<_> = std::fs::read_dir(&old_conf)?
            .filter_map(|e| e.ok())
            .collect();
        entries.sort_by_key(|e| lower(&e.file_name()));
        for e in entries {
            crate::jobs::check_cancelled()?;
            let name = e.file_name().to_string_lossy().into_owned();
            let low = name.to_ascii_lowercase();
            let target = new_conf.join(&name);
            if CARRIED_CONF.contains(&low.as_str()) || !new_names.contains(&low) {
                copy_tree(&e.path(), &target)?;
                a.carried.push(format!("conf\\{name}"));
            } else if e.path().is_file() {
                let same = std::fs::read(e.path())? == std::fs::read(&target).unwrap_or_default();
                if !same {
                    a.replaced_conf.push(format!(
                        "conf\\{name} is Tomcat {}'s default now; your old copy stays in the retained Tomcat folder. If you changed it, apply your change again.",
                        input.new_version
                    ));
                }
            }
        }
    }

    // webapps\
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Carrying your own web apps");
    let old_apps = scan_old_webapps(&old.join("webapps"))?;
    a.review.extend(old_apps.review.iter().cloned());
    a.own_apps = plan_own_apps(&old_apps, input.javax);
    if old_apps.custom_root {
        // Your ROOT replaces the new build's stock one.
        let stock = prepared.join("webapps").join("ROOT");
        if stock.exists() {
            std::fs::remove_dir_all(&stock)?;
        }
        a.carried.push(
            "webapps\\ROOT is yours (it holds more than Tomcat's own start page), so Tomcat's new start page isn't used"
                .to_owned(),
        );
    }
    for app in &a.own_apps {
        let to = prepared.join(&app.destination);
        std::fs::create_dir_all(&to)?;
        for entry in &app.entries {
            crate::jobs::check_cancelled()?;
            copy_tree(&old.join("webapps").join(entry), &to.join(entry))?;
        }
        a.carried.push(format!(
            "{}\\{} (your web app {})",
            app.destination,
            app.entries.join(", "),
            app.name
        ));
    }
    if input.javax && !a.own_apps.is_empty() {
        let ctx = old_conf.join("Catalina");
        if ctx.is_dir() && std::fs::read_dir(&ctx).is_ok_and(|mut r| r.next().is_some()) {
            a.warnings.push(
                "conf\\Catalina holds context files for your web apps. Your apps move to webapps-javaee, so check that those files still point at the right place after the update."
                    .to_owned(),
            );
        }
    }

    // XAMPP's scripts
    crate::jobs::report_progress("Carrying XAMPP's Tomcat scripts");
    for script in SCRIPTS {
        let from = old.join(script);
        if !from.is_file() {
            continue;
        }
        let to = prepared.join(script);
        if input.line_change && script == INSTALL_SCRIPT {
            let bytes = std::fs::read(&from)?;
            match rewrite_service_name(&bytes, input.new_major) {
                Some((new_bytes, old_name)) => {
                    std::fs::write(&to, new_bytes)?;
                    let new_name = format!("Tomcat{}", input.new_major);
                    a.service_script_note = Some(format!(
                        "{script}: the service name {old_name} is now {new_name}; nothing else in it was changed"
                    ));
                    a.carried.push(format!("{script} (service name {old_name} -> {new_name})"));
                    continue;
                }
                None => a.warnings.push(format!(
                    "{script} doesn't name the Windows service the usual way (install Tomcat<number>), so it was carried unchanged. Check it before installing the service for Tomcat {}.",
                    input.new_major
                )),
            }
        }
        std::fs::copy(&from, &to)?;
        a.carried.push(script.to_owned());
    }

    // Everything else in the old folder, for review.
    let new_top = names_in(new_home);
    let mut top: Vec<_> = std::fs::read_dir(old)?.filter_map(|e| e.ok()).collect();
    top.sort_by_key(|e| lower(&e.file_name()));
    for e in top {
        let name = e.file_name().to_string_lossy().into_owned();
        let low = name.to_ascii_lowercase();
        if HANDLED_TOP.contains(&low.as_str())
            || SCRIPTS.contains(&low.as_str())
            || new_top.contains(&low)
        {
            continue;
        }
        a.review.push(format!(
            "{name} is in your old Tomcat folder and wasn't carried"
        ));
    }
    let tomcat_exe = regex::Regex::new(r"^tomcat\d+w?\.exe$").unwrap();
    for (dir, keep) in [("lib", true), ("bin", false)] {
        let new_names = names_in(&new_home.join(dir));
        let Ok(rd) = std::fs::read_dir(old.join(dir)) else {
            continue;
        };
        let mut missing: Vec<String> = rd
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| {
                let l = n.to_ascii_lowercase();
                !new_names.contains(&l)
                    && !(keep && is_tomcat_own_lib(&l))
                    && !tomcat_exe.is_match(&l)
            })
            .collect();
        missing.sort();
        for n in missing {
            a.review.push(format!(
                "{dir}\\{n} is in your old Tomcat but not in the new build. If you added it (for example a database driver or setenv.bat), copy it from the retained Tomcat folder into the new Tomcat after the switch; it isn't carried automatically."
            ));
        }
    }
    Ok(a)
}

// ---- the prepare itself ------------------------------------------------------------

pub struct PrepareOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    /// A pinned release (`9.0.124`) or a line (`9.0`).
    pub version: &'a str,
    /// Also start the user's own web apps in the test instance.
    pub deploy_own_apps: bool,
}

const OWN_APPS_NOT_RUN: &str = "Your own web apps weren't run in the test, because they may connect to your databases. They're checked after the switch instead.";

/// The live prepare: reads the real Windows state, downloads if needed, runs
/// Java.
pub fn prepare(opts: PrepareOptions) -> Result<TomcatPrepareReport> {
    let root = crate::mariadb_update::resolve_root(opts.xampp_root)?;
    crate::safety_io::separate(&root, opts.work_root)?;
    crate::safety_io::require_supported_paths(&root, opts.work_root)?;
    let check = inventory::check(&root, opts.work_root);
    prepare_with(&root, &opts, &check, &release::LiveNet, &LiveRunner)
}

/// [`prepare`] with the check, the network and the programs passed in.
pub fn prepare_with(
    root: &Path,
    opts: &PrepareOptions,
    check: &TomcatCheck,
    net: &dyn Net,
    runner: &dyn Runner,
) -> Result<TomcatPrepareReport> {
    let work = opts.work_root;
    crate::safety_io::separate(root, work)?;
    crate::safety_io::require_supported_paths(root, work)?;
    let _production = crate::safety_io::operation_lock(root)?;
    let _work = crate::safety_io::operation_lock(work)?;
    crate::component_swap::ensure_no_component_update_open(work)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(work, "preparing Tomcat")?;

    // Gates: installed, the target line is allowed, the version is pinned.
    let installed = check
        .component
        .as_ref()
        .filter(|_| check.installed)
        .ok_or_else(|| {
            MigrateError::GateBlocked("Tomcat isn't installed in this XAMPP folder".into())
        })?;
    let from_version = installed.version.clone().ok_or_else(|| {
        MigrateError::GateBlocked("the installed Tomcat's version couldn't be read".into())
    })?;
    let from = ComponentVersion::parse_release(&from_version).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "the installed Tomcat version {from_version} isn't a release number"
        ))
    })?;
    let requested_line = opts
        .version
        .split('.')
        .take(2)
        .collect::<Vec<_>>()
        .join(".");
    let installed_line = check.line.clone().unwrap_or_default();
    let target = check
        .targets
        .iter()
        .find(|t| t.line == requested_line)
        .ok_or_else(|| {
            MigrateError::GateBlocked(format!(
                "Tomcat {requested_line} isn't a line this install can update to"
            ))
        })?;
    if !target.available {
        return Err(MigrateError::GateBlocked(
            target.refusal.clone().unwrap_or_else(|| {
                format!("Tomcat {requested_line} can't be chosen for this install")
            }),
        ));
    }
    let pinned: TomcatRelease = release::find_pinned(work, opts.version).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "no pinned Tomcat release matches {}; download and verify it first (`tomcat release pin {} --approve`)",
            opts.version, opts.version
        ))
    })?;
    let to = ComponentVersion::parse_release(&pinned.version).ok_or_else(|| {
        MigrateError::GateBlocked(format!("{} isn't a release number", pinned.version))
    })?;
    if to <= from {
        return Err(MigrateError::GateBlocked(format!(
            "Tomcat {} isn't newer than the installed {from_version}; an update only goes forward",
            pinned.version
        )));
    }
    let line_change = format!("{}.{}", to.major, to.minor) != installed_line;
    let javax = line_change && target.javax_conversion;
    let java_home = check.target_java.as_ref().and_then(|t| t.java.clone());

    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress(&format!(
        "Checking the downloaded Tomcat {} and unpacking it",
        pinned.version
    ));
    let extract: TomcatExtract = release::download_and_extract_with(net, work, &pinned)?;

    let old_tomcat = root.join("tomcat");
    crate::jobs::report_progress("Recording what's in your Tomcat folder");
    let source = capture_source(&old_tomcat)?;

    // Replace an earlier prepared Tomcat of this app: only folders that
    // have this app's marker beside them.
    remove_earlier_prepared(work)?;
    let final_dir = prepared_dir(work, &pinned.version);
    let partial = {
        let mut p = final_dir.as_os_str().to_owned();
        p.push(".partial");
        PathBuf::from(p)
    };
    let built = build(
        root,
        opts,
        runner,
        &BuildFacts {
            old_tomcat: &old_tomcat,
            extract: &extract,
            partial: &partial,
            final_dir: &final_dir,
            from_version: &from_version,
            to_version: &pinned.version,
            to_major: to.major,
            line_change,
            javax,
            java_home: java_home.as_ref(),
        },
    );
    let mut report = match built {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&partial);
            return Err(e);
        }
    };

    // Finish: move into place, record, mark.
    let finish = (|| -> Result<()> {
        crate::jobs::check_cancelled()?;
        if final_dir.exists() {
            std::fs::remove_dir_all(&final_dir)?;
        }
        crate::component_swap::rename_with_retry(&partial, &final_dir, RENAME_TIMEOUT)?;
        let files = crate::file_inventory::FileInventory::capture(&final_dir)?;
        let marker = PreparedMarker {
            version: pinned.version.clone(),
            from_version: from_version.clone(),
            xampp_root: root.to_path_buf(),
            ready: report.ready,
            line_change,
            javax_conversion: javax,
            server_xml_mode: report.server_xml_mode,
            java: report.java.clone(),
            own_apps: report.own_apps.clone(),
            prepared_at: report.created_at,
            report_path: Some(report_path(work)),
            files: Some(files),
            source: Some(source),
        };
        marker.verify_source(root)?; // production didn't change meanwhile
        report.report_path = Some(report_path(work));
        write_report(&report, work)?;
        crate::safety_io::atomic_write(
            &marker_path(work, &pinned.version),
            &serde_json::to_vec_pretty(&marker)?,
        )?;
        Ok(())
    })();
    if let Err(e) = finish {
        let _ = std::fs::remove_dir_all(&partial);
        let _ = std::fs::remove_dir_all(&final_dir);
        let _ = std::fs::remove_file(marker_path(work, &pinned.version));
        return Err(e);
    }
    Ok(report)
}

fn remove_earlier_prepared(work: &Path) -> Result<()> {
    let dir = prepared_root(work);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Ok(());
    };
    for e in rd.filter_map(|e| e.ok()) {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(version) = name.strip_suffix(".prepared.json") {
            if load_marker(work, version).is_some() {
                let folder = dir.join(version);
                if folder.is_dir() {
                    std::fs::remove_dir_all(&folder)?;
                }
                std::fs::remove_file(e.path())?;
            }
        } else if name.ends_with(".partial") && e.path().is_dir() {
            std::fs::remove_dir_all(e.path())?;
        }
    }
    Ok(())
}

struct BuildFacts<'a> {
    old_tomcat: &'a Path,
    extract: &'a TomcatExtract,
    partial: &'a Path,
    final_dir: &'a Path,
    from_version: &'a str,
    to_version: &'a str,
    to_major: u32,
    line_change: bool,
    javax: bool,
    java_home: Option<&'a super::java::JavaHome>,
}

/// Assembly, configtest and the test instance; everything before the
/// finishing steps. Leaves the tree in `partial`.
fn build(
    root: &Path,
    opts: &PrepareOptions,
    runner: &dyn Runner,
    f: &BuildFacts,
) -> Result<TomcatPrepareReport> {
    let work = opts.work_root;
    if f.partial.exists() {
        std::fs::remove_dir_all(f.partial)?;
    }
    std::fs::create_dir_all(prepared_root(work))?;
    let assembly = assemble(&AssembleInput {
        old: f.old_tomcat,
        new_home: &f.extract.home,
        prepared: f.partial,
        new_version: f.to_version,
        new_major: f.to_major,
        line_change: f.line_change,
        javax: f.javax,
    })?;

    let mut blockers: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = assembly.warnings.clone();
    if f.javax && !assembly.own_apps.is_empty() {
        warnings.push(format!(
            "Tomcat {} uses the jakarta namespace and your web apps use javax. They're placed in webapps-javaee, where Tomcat converts them when it starts. Test each of your web apps after the update.",
            f.to_version
        ));
    }
    let mut server_xml_mode = ServerXmlMode::Carried;
    let java_path = f.java_home.map(|j| j.path.join("bin").join("java.exe"));
    let java_feature = f.java_home.and_then(|j| j.feature);
    let java_text = f.java_home.map(|j| j.describe());

    let mut configtest = None;
    let mut test = None;
    match &java_path {
        None => blockers.push(format!(
            "No Java was found for Tomcat {} to run on, so the new Tomcat couldn't be tested.",
            f.to_version
        )),
        Some(java) if !java.is_file() => blockers.push(format!(
            "{} doesn't exist, so the new Tomcat couldn't be tested.",
            java.display()
        )),
        Some(java) => {
            crate::jobs::check_cancelled()?;
            crate::jobs::report_progress("Checking your settings with the new Tomcat (configtest)");
            let run = |dir: &Path| -> Result<ConfigTestSummary> {
                let raw = match runner.configtest(java, java_feature, dir, dir) {
                    Ok(r) => Ok(r),
                    Err(MigrateError::Cancelled) => return Err(MigrateError::Cancelled),
                    Err(e) => Err(e.to_string()),
                };
                Ok(summarize(java, &raw))
            };
            let mut summary = run(f.partial)?;
            if !summary.ok() && summary.error.is_none() && f.line_change {
                // The new Tomcat can't load the carried settings. If
                // server.xml is stock, try the new build's own with your
                // ports.
                let server = f.partial.join("conf").join("server.xml");
                let old_xml = std::fs::read_to_string(&server).unwrap_or_default();
                let new_xml =
                    std::fs::read_to_string(f.extract.home.join("conf").join("server.xml"))
                        .unwrap_or_default();
                let first = summary.severe.first().cloned().unwrap_or_else(|| {
                    format!(
                        "configtest ended with exit code {}",
                        summary.exit_code.unwrap_or(-1)
                    )
                });
                match server_xml::fallback(&old_xml, &new_xml) {
                    Err(extras) => {
                        blockers.push(format!(
                            "Your server.xml has settings Tomcat {} can't load ({first}). It also has more than Tomcat's stock structure ({}), so it wasn't replaced. Fix it in the prepared copy at {} or by hand, then prepare again.",
                            f.to_version,
                            extras.join("; "),
                            f.final_dir.join("conf").join("server.xml").display()
                        ));
                    }
                    Ok(text) => {
                        crate::jobs::check_cancelled()?;
                        crate::jobs::report_progress("Trying the new server.xml with your ports");
                        std::fs::write(&server, &text)?;
                        let again = run(f.partial)?;
                        if again.ok() {
                            server_xml_mode = ServerXmlMode::NewWithOldPorts;
                            warnings.push(format!(
                                "Tomcat {} couldn't load your server.xml ({first}). The prepared copy uses Tomcat {}'s own server.xml with your shutdown port, HTTP port, redirect port and AJP connector applied. Your old file stays in the retained Tomcat folder.",
                                f.to_version, f.to_version
                            ));
                            summary = again;
                        } else {
                            std::fs::write(&server, &old_xml)?;
                            blockers.push(format!(
                                "Your server.xml has settings Tomcat {} can't load ({first}). Tomcat's own server.xml with your ports didn't load either. Fix it in the prepared copy at {} or by hand, then prepare again.",
                                f.to_version,
                                f.final_dir.join("conf").join("server.xml").display()
                            ));
                        }
                    }
                }
            }
            if let Some(e) = &summary.error {
                blockers.push(format!("configtest didn't run: {e}"));
            } else if !summary.ok() && blockers.is_empty() {
                if summary.severe.is_empty() {
                    blockers.push(format!(
                        "configtest ended with exit code {} and no explanation; its last output is in the report.",
                        summary.exit_code.unwrap_or(-1)
                    ));
                }
                for line in summary.severe.iter().take(5) {
                    blockers.push(format!(
                        "Tomcat {} reported a problem with your settings: {line}",
                        f.to_version
                    ));
                }
            }
            let configtest_ok = summary.ok();
            configtest = Some(summary);
            // Leave the prepared tree as freshly built: no logs from the run.
            for d in ["logs", "temp", "work"] {
                clear_contents(&f.partial.join(d))?;
            }

            if configtest_ok {
                crate::jobs::check_cancelled()?;
                crate::jobs::report_progress(
                    "Starting a test copy of the new Tomcat on free ports",
                );
                let stock_root = f.extract.home.join("webapps").join("ROOT");
                let ctx = TestContext {
                    java,
                    java_feature,
                    version: f.to_version,
                    home: f.partial,
                    stock_root: &stock_root,
                    base: work.join(TEST_DIR).join(f.to_version),
                    logs_keep: work.join(TEST_LOGS_DIR).join(f.to_version),
                    deploy_own_apps: opts.deploy_own_apps,
                    own_apps: &assembly.own_apps,
                };
                let outcome = runner.test_instance(&ctx)?;
                for d in ["logs", "temp", "work"] {
                    clear_contents(&f.partial.join(d))?;
                }
                blockers.extend(outcome.blockers.iter().cloned());
                test = Some(outcome);
            }
        }
    }
    if let Some(c) = &configtest {
        if !c.warnings.is_empty() {
            warnings.push(format!(
                "configtest printed {} warning(s); they're listed in the review.",
                c.warnings.len()
            ));
        }
    }
    if !assembly.own_apps.is_empty() && !opts.deploy_own_apps {
        warnings.push(OWN_APPS_NOT_RUN.to_owned());
    }

    let ready = blockers.is_empty();
    Ok(TomcatPrepareReport {
        created_at: Utc::now(),
        xampp_root: root.to_path_buf(),
        from_version: f.from_version.to_owned(),
        target_version: f.to_version.to_owned(),
        line_change: f.line_change,
        javax_conversion: f.javax,
        prepared_dir: f.final_dir.to_path_buf(),
        carried: assembly.carried,
        replaced_conf: assembly.replaced_conf,
        own_apps: assembly.own_apps.clone(),
        review: assembly.review,
        server_xml_mode,
        service_script_note: assembly.service_script_note,
        java: java_text,
        configtest,
        test,
        own_apps_not_run_note: (!assembly.own_apps.is_empty() && !opts.deploy_own_apps)
            .then(|| OWN_APPS_NOT_RUN.to_owned()),
        deploy_own_apps: opts.deploy_own_apps,
        blockers,
        warnings,
        ready,
        report_path: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tomcat_update::server_xml::STOCK_9;

    fn temp(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("tomcat-prep-{tag}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(base: &Path, rel: &str, text: &str) {
        let p = base.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// An old XAMPP-style Tomcat 8.5 folder.
    fn old_tomcat(base: &Path) -> PathBuf {
        let t = base.join("old");
        write(&t, "RELEASE-NOTES", "Apache Tomcat Version 8.5.96\n");
        write(&t, "LICENSE", "old license");
        write(&t, "catalina_start.bat", "@echo off\r\nstart\r\n");
        write(&t, "catalina_stop.bat", "stop\r\n");
        write(
            &t,
            "tomcat_service_install.bat",
            "@echo off\r\n.\\bin\\service.bat install Tomcat8\r\necho \u{e9}\r\n",
        );
        write(&t, "tomcat_service_uninstall.bat", "remove\r\n");
        write(&t, "NOTES-MINE.txt", "mine");
        write(&t, "bin/catalina.bat", "old");
        write(&t, "bin/setenv.bat", "set X=1");
        write(&t, "bin/tomcat8.exe", "exe");
        write(&t, "lib/catalina.jar", "old");
        write(&t, "lib/mysql-connector.jar", "driver");
        write(&t, "conf/server.xml", STOCK_9);
        write(&t, "conf/tomcat-users.xml", "<users-old/>");
        write(&t, "conf/context.xml", "<Context old/>");
        write(&t, "conf/web.xml", "old web");
        write(&t, "conf/logging.properties", "same");
        write(&t, "conf/keystore.jks", "keys");
        write(&t, "conf/Catalina/localhost/blog.xml", "<Context/>");
        write(&t, "webapps/ROOT/index.jsp", "stock");
        write(&t, "webapps/ROOT/WEB-INF/web.xml", "x");
        write(&t, "webapps/docs/index.html", "docs");
        write(&t, "webapps/blog/index.jsp", "blog");
        write(&t, "webapps/shop.war", "war");
        write(&t, "webapps/shop/index.jsp", "exploded");
        write(&t, "webapps/loose.txt", "x");
        write(&t, "logs/catalina.log", "old log");
        write(&t, "temp/x", "x");
        write(&t, "work/Catalina/y", "y");
        t
    }

    fn new_build(base: &Path, version: &str) -> PathBuf {
        let t = base.join("new");
        write(
            &t,
            "RELEASE-NOTES",
            &format!("Apache Tomcat Version {version}\n"),
        );
        write(&t, "LICENSE", "new license");
        write(&t, "bin/catalina.bat", "new");
        write(&t, "bin/bootstrap.jar", "jar");
        write(&t, "lib/catalina.jar", "new");
        write(&t, "conf/server.xml", STOCK_9);
        write(&t, "conf/tomcat-users.xml", "<users-new/>");
        write(&t, "conf/context.xml", "<Context new/>");
        write(&t, "conf/web.xml", "new web");
        write(&t, "conf/logging.properties", "same");
        write(&t, "conf/catalina.policy", "policy");
        write(&t, "webapps/ROOT/index.jsp", "new stock");
        write(&t, "webapps/docs/index.html", "new docs");
        write(&t, "webapps/examples/a", "new");
        write(&t, "webapps/manager/a", "new");
        write(&t, "webapps/host-manager/a", "new");
        write(&t, "temp/safeToDelete.tmp", "");
        std::fs::create_dir_all(t.join("logs")).unwrap();
        std::fs::create_dir_all(t.join("work")).unwrap();
        t
    }

    fn input<'a>(
        old: &'a Path,
        new: &'a Path,
        prepared: &'a Path,
        line_change: bool,
        javax: bool,
    ) -> AssembleInput<'a> {
        AssembleInput {
            old,
            new_home: new,
            prepared,
            new_version: "9.0.124",
            new_major: 9,
            line_change,
            javax,
        }
    }

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn patch_update_keeps_the_old_conf_wholesale() {
        let b = temp("patch");
        let (old, new) = (old_tomcat(&b), new_build(&b, "8.5.100"));
        let out = b.join("out");
        let a = assemble(&input(&old, &new, &out, false, false)).unwrap();
        assert_eq!(read(&out.join("conf/web.xml")), "old web");
        assert_eq!(read(&out.join("conf/tomcat-users.xml")), "<users-old/>");
        assert!(out.join("conf/keystore.jks").exists());
        // A file only the new build has is added.
        assert_eq!(read(&out.join("conf/catalina.policy")), "policy");
        assert!(a.replaced_conf.is_empty());
        // bin and lib come from the new build.
        assert_eq!(read(&out.join("bin/catalina.bat")), "new");
        assert_eq!(read(&out.join("lib/catalina.jar")), "new");
        assert_eq!(read(&out.join("LICENSE")), "new license");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn line_change_carries_three_files_and_extras_and_lists_replaced_ones() {
        let b = temp("line");
        let (old, new) = (old_tomcat(&b), new_build(&b, "9.0.124"));
        let out = b.join("out");
        let a = assemble(&input(&old, &new, &out, true, false)).unwrap();
        assert_eq!(read(&out.join("conf/tomcat-users.xml")), "<users-old/>");
        assert_eq!(read(&out.join("conf/context.xml")), "<Context old/>");
        assert_eq!(read(&out.join("conf/server.xml")), STOCK_9);
        assert_eq!(read(&out.join("conf/web.xml")), "new web");
        assert_eq!(read(&out.join("conf/catalina.policy")), "policy");
        assert!(out.join("conf/keystore.jks").exists());
        assert!(out.join("conf/Catalina/localhost/blog.xml").exists());
        assert_eq!(a.replaced_conf.len(), 1, "{:?}", a.replaced_conf);
        assert_eq!(
            a.replaced_conf[0],
            "conf\\web.xml is Tomcat 9.0.124's default now; your old copy stays in the retained Tomcat folder. If you changed it, apply your change again."
        );
        // The identical logging.properties isn't reported.
        assert!(!a.replaced_conf.iter().any(|r| r.contains("logging")));
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn own_apps_are_carried_and_stock_apps_come_from_the_new_build() {
        let b = temp("apps");
        let (old, new) = (old_tomcat(&b), new_build(&b, "8.5.100"));
        let out = b.join("out");
        let a = assemble(&input(&old, &new, &out, false, false)).unwrap();
        assert_eq!(read(&out.join("webapps/blog/index.jsp")), "blog");
        assert!(out.join("webapps/shop.war").is_file());
        assert!(out.join("webapps/shop/index.jsp").is_file());
        assert_eq!(read(&out.join("webapps/docs/index.html")), "new docs");
        assert_eq!(read(&out.join("webapps/ROOT/index.jsp")), "new stock");
        assert!(!out.join("webapps/loose.txt").exists());
        assert!(a.review.iter().any(|r| r.contains("loose.txt")));
        let names: Vec<_> = a.own_apps.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["blog", "shop"]);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn a_custom_root_is_carried_and_a_stock_root_is_not() {
        let stock = temp("root-stock");
        write(&stock, "index.jsp", "x");
        write(&stock, "asf-logo-wide.svg", "x");
        write(&stock, "bg-nav.png", "x");
        write(&stock, "WEB-INF/web.xml", "x");
        write(&stock, "RELEASE-NOTES.txt", "x");
        assert!(custom_root_files(&stock).is_empty());
        write(&stock, "WEB-INF/classes/App.class", "x");
        assert_eq!(custom_root_files(&stock), vec!["WEB-INF/classes/App.class"]);
        let _ = std::fs::remove_dir_all(&stock);

        let b = temp("root");
        let (old, new) = (old_tomcat(&b), new_build(&b, "8.5.100"));
        write(&old, "webapps/ROOT/home.html", "my site");
        let out = b.join("out");
        let a = assemble(&input(&old, &new, &out, false, false)).unwrap();
        // The old ROOT replaces the stock one; the new stock index isn't there.
        assert_eq!(read(&out.join("webapps/ROOT/home.html")), "my site");
        assert_eq!(read(&out.join("webapps/ROOT/index.jsp")), "stock");
        assert!(a.own_apps.iter().any(|o| o.name == "ROOT"));
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn javax_conversion_moves_apps_to_webapps_javaee_preferring_the_war() {
        let b = temp("javax");
        let (old, new) = (old_tomcat(&b), new_build(&b, "10.1.62"));
        let out = b.join("out");
        let a = assemble(&AssembleInput {
            new_version: "10.1.62",
            new_major: 10,
            ..input(&old, &new, &out, true, true)
        })
        .unwrap();
        assert!(out.join("webapps-javaee/blog/index.jsp").is_file());
        assert!(out.join("webapps-javaee/shop.war").is_file());
        assert!(!out.join("webapps-javaee/shop").exists());
        assert!(!out.join("webapps/blog").exists());
        assert!(!out.join("webapps/shop.war").exists());
        // Stock apps stay in webapps.
        assert!(out.join("webapps/docs").is_dir());
        let shop = a.own_apps.iter().find(|o| o.name == "shop").unwrap();
        assert_eq!(shop.destination, "webapps-javaee");
        assert_eq!(shop.entries, vec!["shop.war"]);
        assert!(shop
            .note
            .as_deref()
            .unwrap()
            .contains("only the .war is used"));
        assert!(a.warnings.iter().any(|w| w.contains("conf\\Catalina")));
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn service_name_is_rewritten_byte_for_byte_otherwise() {
        let script = b"@echo off\r\n.\\bin\\service.bat install Tomcat8\r\necho \xe9 caf\xe9\r\n";
        let (out, old) = rewrite_service_name(script, 9).unwrap();
        assert_eq!(old, "Tomcat8");
        assert_eq!(
            out,
            b"@echo off\r\n.\\bin\\service.bat install Tomcat9\r\necho \xe9 caf\xe9\r\n".to_vec()
        );
        assert!(rewrite_service_name(b"no service here", 9).is_none());

        let b = temp("script");
        let (old, new) = (old_tomcat(&b), new_build(&b, "9.0.124"));
        let outdir = b.join("out");
        let a = assemble(&input(&old, &new, &outdir, true, false)).unwrap();
        let bytes = std::fs::read(outdir.join("tomcat_service_install.bat")).unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("install Tomcat9\r\n"));
        assert!(a
            .service_script_note
            .as_deref()
            .unwrap()
            .contains("Tomcat8 is now Tomcat9"));
        // The other scripts are carried untouched, and a patch update keeps the name.
        assert_eq!(
            std::fs::read(outdir.join("catalina_start.bat")).unwrap(),
            b"@echo off\r\nstart\r\n"
        );
        let out2 = b.join("out2");
        let a2 = assemble(&input(&old, &new, &out2, false, false)).unwrap();
        assert!(a2.service_script_note.is_none());
        assert!(String::from_utf8_lossy(
            &std::fs::read(out2.join("tomcat_service_install.bat")).unwrap()
        )
        .contains("install Tomcat8"));
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn logs_temp_and_work_start_empty_and_other_items_are_listed() {
        let b = temp("empty");
        let (old, new) = (old_tomcat(&b), new_build(&b, "8.5.100"));
        let out = b.join("out");
        let a = assemble(&input(&old, &new, &out, false, false)).unwrap();
        for d in ["logs", "temp", "work"] {
            assert!(out.join(d).is_dir());
            assert_eq!(std::fs::read_dir(out.join(d)).unwrap().count(), 0, "{d}");
        }
        assert!(a.review.iter().any(|r| r.starts_with("NOTES-MINE.txt")));
        assert!(a
            .review
            .iter()
            .any(|r| r.starts_with("lib\\mysql-connector.jar")));
        assert!(a.review.iter().any(|r| r.starts_with("bin\\setenv.bat")));
        // Tomcat's own tomcat8.exe and catalina.jar aren't flagged.
        assert!(!a
            .review
            .iter()
            .any(|r| r.contains("tomcat8.exe") || r.contains("catalina.jar")));
        // Nothing was written to the old folder.
        assert_eq!(read(&old.join("conf/web.xml")), "old web");
        assert!(old.join("logs/catalina.log").exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn configtest_output_is_parsed_into_severe_and_warning_lines() {
        let text = "27-Nov-2026 10:00:00.000 INFO [main] a.B.c Server version name: Apache Tomcat/9.0.124\n\
                    27-Nov-2026 10:00:00.100 WARNING [main] org.apache.catalina.core.AprLifecycleListener.init An older version\n\
                    27-Nov-2026 10:00:00.200 SEVERE [main] org.apache.catalina.startup.Catalina.load Error in server.xml\n\
                    \tat org.x.Y(Y.java:1)\n\
                    SEVERE: two line style\n\
                    INFO: ignored\n";
        let (severe, warnings) = parse_log(text);
        assert_eq!(severe.len(), 2);
        assert!(severe[0].contains("Error in server.xml"));
        assert_eq!(warnings.len(), 1);
        let s = summarize(
            Path::new("java"),
            &Ok(RawRun {
                exit_code: Some(1),
                output: text.into(),
            }),
        );
        assert!(!s.ok());
        let clean = summarize(
            Path::new("java"),
            &Ok(RawRun {
                exit_code: Some(0),
                output: "INFO x".into(),
            }),
        );
        assert!(clean.ok());
        let failed = summarize(Path::new("java"), &Err("timed out".into()));
        assert!(!failed.ok());
    }

    #[test]
    fn source_fingerprint_notices_changes_but_not_logs_or_stock_apps() {
        let b = temp("fp");
        let old = old_tomcat(&b);
        let before = capture_source(&old).unwrap();
        write(&old, "logs/catalina.log", "more log lines");
        write(&old, "webapps/docs/index.html", "docs changed");
        write(&old, "temp/new", "x");
        assert_eq!(capture_source(&old).unwrap(), before);
        write(&old, "webapps/blog/index.jsp", "blog changed");
        assert_ne!(capture_source(&old).unwrap(), before);
        let _ = std::fs::remove_dir_all(&b);
    }

    // ---- the whole flow with a fake runner ----

    struct FakeRunner {
        /// Outputs for successive configtest runs.
        outputs: std::cell::RefCell<Vec<RawRun>>,
        runs: std::cell::Cell<usize>,
        tests: std::cell::Cell<usize>,
        cancel_during: bool,
    }

    impl FakeRunner {
        fn new(outputs: Vec<(i32, &str)>) -> Self {
            Self {
                outputs: std::cell::RefCell::new(
                    outputs
                        .into_iter()
                        .map(|(c, o)| RawRun {
                            exit_code: Some(c),
                            output: o.to_owned(),
                        })
                        .collect(),
                ),
                runs: Default::default(),
                tests: Default::default(),
                cancel_during: false,
            }
        }
    }

    impl Runner for FakeRunner {
        fn configtest(&self, _: &Path, _: Option<u32>, home: &Path, base: &Path) -> Result<RawRun> {
            assert_eq!(home, base);
            // The run leaves logs behind, as Tomcat would.
            write(home, "logs/catalina.log", "log from configtest");
            self.runs.set(self.runs.get() + 1);
            if self.cancel_during {
                return Err(MigrateError::Cancelled);
            }
            let mut o = self.outputs.borrow_mut();
            Ok(if o.len() > 1 {
                o.remove(0)
            } else {
                o[0].clone()
            })
        }
        fn test_instance(&self, ctx: &TestContext) -> Result<TestOutcome> {
            self.tests.set(self.tests.get() + 1);
            assert!(ctx.home.join("conf/server.xml").exists());
            write(ctx.home, "logs/catalina.log", "log from test");
            Ok(TestOutcome {
                started: true,
                root_status: Some(200),
                http_port: Some(30000),
                ..Default::default()
            })
        }
    }

    struct World {
        base: PathBuf,
        root: PathBuf,
        work: PathBuf,
        check: TomcatCheck,
    }

    /// An install, a work folder holding a pinned and extracted "9.0.124",
    /// and a check that offers the 9.0 line.
    fn world(tag: &str) -> World {
        let base = temp(tag);
        let root = base.join("xampp");
        for d in ["apache", "mysql", "php", "htdocs"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let old = old_tomcat(&base);
        std::fs::rename(&old, root.join("tomcat")).unwrap();
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let version = "9.0.124";
        let release = TomcatRelease {
            version: version.to_owned(),
            zip_name: release::zip_name(version),
            urls: release::zip_urls(version).unwrap().to_vec(),
            sha512: "0".repeat(128),
            size: 1,
            pinned_at: "2026-11-27".to_owned(),
        };
        release::save_pin(&work, release.clone()).unwrap();
        let check = TomcatCheck {
            xampp_root: root.clone(),
            installed: true,
            component: Some(crate::extra_components::ExtraComponent {
                id: "tomcat",
                name: "Apache Tomcat",
                folder: "tomcat",
                version: Some("8.5.96".to_owned()),
                status: crate::extra_components::ExtraStatus::EndOfLife,
                note: String::new(),
            }),
            line: Some("8.5".to_owned()),
            services: Vec::new(),
            control_panel_processes: Vec::new(),
            control_panel_java: crate::tomcat_update::java::ControlPanelJava {
                key: None,
                variable: "JRE_HOME",
                registry_home: None,
                environment_home: None,
                java: None,
                differs_in_32bit_view: None,
            },
            service_java: Vec::new(),
            unseen_java: Vec::new(),
            ajp: inventory::AjpState::Commented,
            own_webapps: vec!["blog".into(), "shop".into()],
            target_java: Some(inventory::TargetJava {
                source: "control_panel",
                service: None,
                java: Some(crate::tomcat_update::java::JavaHome {
                    path: base.join("java"),
                    version: Some("1.8.0_511".into()),
                    feature: Some(8),
                    read_from: "release file",
                }),
                assumed: false,
            }),
            targets: vec![inventory::Target {
                line: "9.0".into(),
                kind: "newer_line",
                available: true,
                refusal: None,
                java_needed: 8,
                latest_known: Some("9.0.124".into()),
                javax_conversion: false,
                own_webapps: Vec::new(),
                warning: None,
            }],
            findings: Vec::new(),
            support_warning: None,
        };
        // A java.exe that exists (it is never run: the runner is fake).
        write(&base, "java/bin/java.exe", "");
        World {
            base,
            root,
            work,
            check,
        }
    }

    /// A `Net` whose zip is the fake new build (see `zip_of`).
    struct ZipNet(Vec<u8>);
    impl Net for ZipNet {
        fn get_text(&self, _: &str) -> Result<String> {
            Err(MigrateError::Other("no".into()))
        }
        fn download(&self, _: &str, dest: &Path, _: u64) -> Result<()> {
            std::fs::create_dir_all(dest.parent().unwrap())?;
            std::fs::write(dest, &self.0)?;
            Ok(())
        }
    }

    fn zip_of(version: &str) -> Vec<u8> {
        use std::io::Write;
        let major = version.split('.').next().unwrap();
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let top = format!("apache-tomcat-{version}");
        let files: Vec<(String, String)> = vec![
            (
                "RELEASE-NOTES".into(),
                format!("Apache Tomcat Version {version}\n"),
            ),
            ("bin/catalina.bat".into(), "new".into()),
            ("bin/service.bat".into(), "svc".into()),
            ("bin/bootstrap.jar".into(), "jar".into()),
            ("bin/tomcat-juli.jar".into(), "jar".into()),
            (format!("bin/tomcat{major}.exe"), "exe".into()),
            ("lib/catalina.jar".into(), "new".into()),
            ("conf/server.xml".into(), STOCK_9.into()),
            ("conf/web.xml".into(), "new web".into()),
            ("conf/tomcat-users.xml".into(), "<users-new/>".into()),
            ("conf/context.xml".into(), "<Context new/>".into()),
            ("webapps/ROOT/index.jsp".into(), "new stock".into()),
            ("webapps/docs/index.html".into(), "new docs".into()),
        ];
        for (n, t) in files {
            w.start_file(
                format!("{top}/{n}"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            w.write_all(t.as_bytes()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn world_with_zip(tag: &str) -> (World, ZipNet) {
        let w = world(tag);
        let bytes = zip_of("9.0.124");
        use sha2::{Digest, Sha512};
        let sha = hex::encode(Sha512::digest(&bytes));
        let mut pins = release::load_pinned(&w.work);
        let mut r = pins.remove(0);
        r.sha512 = sha;
        release::save_pin(&w.work, r).unwrap();
        (w, ZipNet(bytes))
    }

    fn opts<'a>(w: &'a World, deploy: bool) -> PrepareOptions<'a> {
        PrepareOptions {
            xampp_root: Some(&w.root),
            work_root: &w.work,
            version: "9.0.124",
            deploy_own_apps: deploy,
        }
    }

    #[test]
    fn full_prepare_writes_marker_last_and_leaves_production_alone() {
        let (w, net) = world_with_zip("flow");
        let before = capture_source(&w.root.join("tomcat")).unwrap();
        let runner = FakeRunner::new(vec![(0, "27-Nov-2026 10:00:00.000 INFO [main] ok\n")]);
        let r = prepare_with(&w.root, &opts(&w, false), &w.check, &net, &runner).unwrap();
        assert!(r.ready, "{:?}", r.blockers);
        assert!(r.line_change && !r.javax_conversion);
        assert_eq!(r.server_xml_mode, ServerXmlMode::Carried);
        assert_eq!(runner.runs.get(), 1);
        assert_eq!(runner.tests.get(), 1);
        assert!(r
            .own_apps_not_run_note
            .as_deref()
            .unwrap()
            .starts_with("Your own web apps weren't run in the test"));
        let dir = prepared_dir(&w.work, "9.0.124");
        assert!(dir.join("bin/bootstrap.jar").is_file());
        // The runs' logs were cleared.
        assert_eq!(std::fs::read_dir(dir.join("logs")).unwrap().count(), 0);
        assert!(!prepared_root(&w.work).join("9.0.124.partial").exists());
        let marker = load_marker(&w.work, "9.0.124").unwrap();
        assert!(marker.ready && marker.line_change);
        marker.verify_files(&dir).unwrap();
        marker.verify_source(&w.root).unwrap();
        assert_eq!(capture_source(&w.root.join("tomcat")).unwrap(), before);
        // Drift: a changed conf file makes the marker stale.
        write(
            &w.root.join("tomcat"),
            "conf/tomcat-users.xml",
            "<users-changed/>",
        );
        assert!(marker.verify_source(&w.root).is_err());
        // Nothing was created beside the install.
        let top: Vec<_> = std::fs::read_dir(&w.root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!top.iter().any(|n| n.contains("incoming")), "{top:?}");
        let _ = std::fs::remove_dir_all(&w.base);
    }

    #[test]
    fn a_configtest_severe_line_blocks_with_the_server_xml_message() {
        let (w, net) = world_with_zip("severe");
        // server.xml with an extra Context: no fallback is allowed.
        let bad = STOCK_9.replace(
            "<Engine ",
            "<Context path=\"/x\" docBase=\"C:/x\"/>\n<Engine ",
        );
        write(&w.root.join("tomcat"), "conf/server.xml", &bad);
        let runner = FakeRunner::new(vec![(
            1,
            "27-Nov-2026 10:00:00.000 SEVERE [main] Catalina.load Bad server.xml thing\n",
        )]);
        let r = prepare_with(&w.root, &opts(&w, false), &w.check, &net, &runner).unwrap();
        assert!(!r.ready);
        assert!(
            r.blockers[0].starts_with("Your server.xml has settings Tomcat 9.0.124 can't load"),
            "{:?}",
            r.blockers
        );
        assert!(r.blockers[0].contains("Bad server.xml thing"));
        assert!(r.blockers[0].contains("Fix it in the prepared copy at"));
        assert_eq!(
            runner.tests.get(),
            0,
            "no test instance after a failed configtest"
        );
        assert!(!load_marker(&w.work, "9.0.124").unwrap().ready);
        let _ = std::fs::remove_dir_all(&w.base);
    }

    #[test]
    fn the_fallback_server_xml_is_used_when_it_loads() {
        let (w, net) = world_with_zip("fallback");
        write(
            &w.root.join("tomcat"),
            "conf/server.xml",
            &STOCK_9.replace("port=\"8080\"", "port=\"8180\""),
        );
        let runner = FakeRunner::new(vec![
            (
                1,
                "27-Nov-2026 10:00:00.000 SEVERE [main] Catalina.load old server.xml broke\n",
            ),
            (0, "27-Nov-2026 10:00:01.000 INFO [main] fine\n"),
        ]);
        let r = prepare_with(&w.root, &opts(&w, false), &w.check, &net, &runner).unwrap();
        assert!(r.ready, "{:?}", r.blockers);
        assert_eq!(r.server_xml_mode, ServerXmlMode::NewWithOldPorts);
        assert_eq!(runner.runs.get(), 2);
        assert!(r
            .warnings
            .iter()
            .any(|w| w.contains("couldn't load your server.xml")));
        let text = read(&prepared_dir(&w.work, "9.0.124").join("conf/server.xml"));
        assert_eq!(server_xml::http_ports(&text), vec![8180]);
        let _ = std::fs::remove_dir_all(&w.base);
    }

    #[test]
    fn a_cancelled_prepare_leaves_no_ready_folder_or_marker() {
        let (w, net) = world_with_zip("cancel");
        let mut runner = FakeRunner::new(vec![(0, "")]);
        runner.cancel_during = true;
        let err = prepare_with(&w.root, &opts(&w, false), &w.check, &net, &runner).unwrap_err();
        assert!(matches!(err, MigrateError::Cancelled), "{err}");
        let root = prepared_root(&w.work);
        let left: Vec<_> = std::fs::read_dir(&root)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        assert!(left.is_empty(), "{left:?}");
        assert!(load_marker(&w.work, "9.0.124").is_none());

        // And a cancel flagged before the assembly stops it at the first check.
        let ctrl = crate::jobs::JobControl::new(None);
        ctrl.cancel_flag()
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let runner = FakeRunner::new(vec![(0, "")]);
        let err = crate::jobs::with_job(ctrl, || {
            prepare_with(&w.root, &opts(&w, false), &w.check, &net, &runner)
        })
        .unwrap_err();
        assert!(matches!(err, MigrateError::Cancelled), "{err}");
        assert!(load_marker(&w.work, "9.0.124").is_none());
        assert!(!prepared_dir(&w.work, "9.0.124").exists());
        let _ = std::fs::remove_dir_all(&w.base);
    }

    #[test]
    fn a_refused_line_is_refused_with_the_inventory_reason_before_anything_is_written() {
        let (mut w, net) = world_with_zip("refuse");
        w.check.targets[0].available = false;
        w.check.targets[0].refusal = Some("Tomcat 9.0 needs Java 99 or newer".into());
        let runner = FakeRunner::new(vec![(0, "")]);
        let err = prepare_with(&w.root, &opts(&w, false), &w.check, &net, &runner).unwrap_err();
        assert!(err.to_string().contains("needs Java 99"), "{err}");
        assert!(!prepared_root(&w.work).exists());
        let _ = std::fs::remove_dir_all(&w.base);
    }

    #[test]
    fn a_later_prepare_replaces_only_marked_prepared_folders() {
        let (w, net) = world_with_zip("replace");
        let root = prepared_root(&w.work);
        write(&root, "9.0.1/x", "old prepared");
        std::fs::write(
            marker_path(&w.work, "9.0.1"),
            serde_json::to_vec(&PreparedMarker {
                version: "9.0.1".into(),
                from_version: "8.5.96".into(),
                xampp_root: w.root.clone(),
                ready: true,
                line_change: true,
                javax_conversion: false,
                server_xml_mode: ServerXmlMode::Carried,
                java: None,
                own_apps: Vec::new(),
                prepared_at: Utc::now(),
                report_path: None,
                files: None,
                source: None,
            })
            .unwrap(),
        )
        .unwrap();
        write(&root, "someone-elses/x", "not ours");
        let runner = FakeRunner::new(vec![(0, "")]);
        prepare_with(&w.root, &opts(&w, false), &w.check, &net, &runner).unwrap();
        assert!(!root.join("9.0.1").exists());
        assert!(!marker_path(&w.work, "9.0.1").exists());
        assert!(root.join("someone-elses/x").exists());
        assert!(prepared_dir(&w.work, "9.0.124").is_dir());
        let _ = std::fs::remove_dir_all(&w.base);
    }
    fn prepared_world(tag: &str) -> World {
        let (w, net) = world_with_zip(tag);
        let runner = FakeRunner::new(vec![(
            0,
            "27-Nov-2026 10:00:00.000 INFO [main] ok
",
        )]);
        let r = prepare_with(&w.root, &opts(&w, false), &w.check, &net, &runner).unwrap();
        assert!(r.ready, "{:?}", r.blockers);
        w
    }

    #[test]
    fn review_of_a_valid_marker_returns_the_report() {
        let w = prepared_world("rev-ok");
        for v in [None, Some("9.0.124")] {
            let r = prepared_review(&w.root, &w.work, v);
            assert_eq!(r.reason, None);
            let report = r.report.unwrap();
            assert!(report.ready && report.line_change);
            assert_eq!(report.target_version, "9.0.124");
            assert!(!report.own_apps.is_empty());
        }
        let _ = std::fs::remove_dir_all(&w.base);
    }

    #[test]
    fn review_says_no_prepared_version_when_none_exists() {
        let w = world("rev-none");
        let r = prepared_review(&w.root, &w.work, None);
        assert!(r.report.is_none());
        assert_eq!(r.reason.as_deref(), Some("no prepared version"));
        let _ = std::fs::remove_dir_all(&w.base);
    }

    #[test]
    fn review_refuses_after_production_drift() {
        let w = prepared_world("rev-drift");
        write(
            &w.root.join("tomcat"),
            "conf/tomcat-users.xml",
            "<changed/>",
        );
        let r = prepared_review(&w.root, &w.work, None);
        assert!(r.report.is_none());
        assert_eq!(
            r.reason.as_deref(),
            Some("Tomcat changed since it was prepared; prepare it again")
        );
        let _ = std::fs::remove_dir_all(&w.base);
    }

    #[test]
    fn review_refuses_when_the_prepared_files_changed() {
        let w = prepared_world("rev-files");
        write(&prepared_dir(&w.work, "9.0.124"), "conf/extra.txt", "x");
        std::fs::write(
            prepared_dir(&w.work, "9.0.124").join("lib/catalina.jar"),
            "tampered",
        )
        .unwrap();
        let r = prepared_review(&w.root, &w.work, None);
        assert!(r.report.is_none());
        assert_eq!(
            r.reason.as_deref(),
            Some("the prepared copy changed; prepare it again")
        );
        let _ = std::fs::remove_dir_all(&w.base);
    }

    #[test]
    fn review_refuses_a_marker_that_is_not_ready_or_a_report_that_is_not() {
        let w = prepared_world("rev-notready");
        let mut marker = load_marker(&w.work, "9.0.124").unwrap();
        marker.ready = false;
        std::fs::write(
            marker_path(&w.work, "9.0.124"),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        let r = prepared_review(&w.root, &w.work, None);
        assert!(r.report.is_none());
        assert!(r.reason.unwrap().contains("didn't pass prepare"));
        marker.ready = true;
        std::fs::write(
            marker_path(&w.work, "9.0.124"),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        // A report that says not ready, or lacks fields, means prepare again.
        let path = report_path(&w.work);
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        value["ready"] = serde_json::json!(false);
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let r = prepared_review(&w.root, &w.work, None);
        assert!(r.report.is_none() && r.reason.is_some());
        value.as_object_mut().unwrap().remove("own_apps");
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let r = prepared_review(&w.root, &w.work, None);
        assert!(r.report.is_none() && r.reason.is_some());
        let _ = std::fs::remove_dir_all(&w.base);
    }
}
