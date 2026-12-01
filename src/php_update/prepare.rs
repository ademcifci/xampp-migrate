//! Prepare a pinned PHP build to replace XAMPP's (P3, plan §5.3, §5.4,
//! §5.6). Production is only read: everything is written under the work
//! folder.
//!
//! - `php-staged\php-<version>`: the new PHP with XAMPP's extras and the
//!   production `php.ini` copied in. This is what the switch (P4) installs.
//! - `php-test\`: a test `php.ini`, Apache config, page, logs and temp
//!   folders. The test `php.ini` points every path that production's points
//!   into the XAMPP folder (extensions, logs, sessions, uploads) here
//!   instead, so testing reads nothing from the old PHP and writes nothing
//!   into XAMPP.
//!
//! The test web server runs production's own `httpd.exe` read-only, with a
//! minimal generated config (plan §5.6 said a copy of production's; that
//! would write logs, a PID file and an SSL cache into XAMPP's Apache folder
//! and try to listen on 80 and 443). It listens on 127.0.0.1:8080 only.

use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use super::inventory::{self, FindingLevel, PhpFinding};
use super::release::{self, PhpRelease};
use super::PhpVersion;
use crate::error::{MigrateError, Result};

const TEST_DIR: &str = "php-test";
/// The test web server's port, unless this install's Apache uses it
/// (see [`choose_test_port`]).
const TEST_PORT: u16 = 8080;
const TEST_PAGE: &str = "xampp-toolbox-php-test.php";
const TEST_PAGE_SOURCE: &str = "<?php\nheader('Content-Type: application/json');\n\
echo json_encode(['version' => PHP_VERSION, 'sapi' => PHP_SAPI, 'extensions' => get_loaded_extensions()]);\n";

/// Directives whose production values point into the XAMPP folder and would
/// be read or written while testing.
const TEST_PATH_DIRECTIVES: &[&str] = &[
    "extension_dir",
    "error_log",
    "session.save_path",
    "upload_tmp_dir",
    "sys_temp_dir",
    // Files a live site may share: a test must not write them, and mail
    // must go nowhere (the command named here doesn't exist).
    "sendmail_path",
    "opcache.file_cache",
    "xdebug.log",
    "xdebug.output_dir",
    "mail.log",
    "soap.wsdl_cache_dir",
];

/// Directives that would run the operator's own code (often a live site's
/// bootstrap under htdocs) before or after every test page. The test page
/// doesn't need them, so the test `php.ini` turns them off and preparation
/// says so instead of claiming it exercised them.
const TEST_DISABLED_DIRECTIVES: &[&str] = &["auto_prepend_file", "auto_append_file"];

/// Apache modules the test config loads from production's `apache\modules`
/// (read-only): enough for `Require`, MIME types and `DirectoryIndex`.
const TEST_APACHE_MODULES: &[(&str, &str)] = &[
    ("authz_core_module", "mod_authz_core.so"),
    ("mime_module", "mod_mime.so"),
    ("dir_module", "mod_dir.so"),
];

#[derive(Debug, Clone, Serialize)]
pub struct PhpPrepareReport {
    pub created_at: DateTime<Utc>,
    pub xampp_root: PathBuf,
    pub current_version: Option<String>,
    pub target_version: String,
    pub line_change: bool,
    pub prepared_dir: PathBuf,
    pub test_dir: PathBuf,
    /// XAMPP extras copied from the old `php` folder.
    pub carried_over: Vec<String>,
    /// The old PHP build's own files (top-level DLLs and programs), left
    /// behind on purpose.
    pub left_behind: Vec<String>,
    pub enabled_extensions: Vec<String>,
    /// Enabled extension DLLs the official build lacks, copied from the
    /// current `php\ext` (same release line only).
    pub copied_extensions: Vec<String>,
    /// Enabled extensions php.ini loads by a full path outside the PHP
    /// folder. They stay where they are; the tests below load them.
    pub outside_extensions: Vec<String>,
    pub missing_extension_files: Vec<String>,
    pub cli: Option<inventory::PhpCli>,
    pub cli_error: Option<String>,
    /// Modules the current PHP loads that the new one doesn't.
    pub modules_lost: Vec<String>,
    /// Settings the new PHP reports as deprecated, commented out in the
    /// prepared php.ini (production's is untouched).
    pub commented_out_settings: Vec<String>,
    /// `auto_prepend_file` / `auto_append_file` settings from production's
    /// php.ini (`directive = value`). They were turned off while testing, so
    /// the files they name were never run by the new PHP.
    pub auto_includes_not_tested: Vec<String>,
    /// The `PATH` entry for the old `php` folder was swapped for the
    /// prepared one while testing (false: `PATH` doesn't name it).
    pub path_names_php_folder: bool,
    /// DLLs both `apache\bin` and the new PHP ship, and which of them the
    /// test loaded before PHP.
    pub shared_dlls: Vec<SharedDll>,
    /// Extensions the current PHP loads that the new one didn't load under
    /// the test web server.
    pub apache_extensions_lost: Vec<String>,
    /// PHP's startup messages from the test web server's log.
    pub apache_php_startup_messages: Vec<String>,
    pub vc_runtime: Option<String>,
    pub vc_runtime_needed: Option<String>,
    pub apache_config_test: Option<CommandOutcome>,
    pub test_server: Option<TestServerOutcome>,
    pub findings: Vec<PhpFinding>,
    /// No blockers: this prepared PHP can be switched in (P4).
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommandOutcome {
    pub ok: bool,
    pub output: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TestServerOutcome {
    pub url: String,
    pub ok: bool,
    pub php_version: Option<String>,
    pub sapi: Option<String>,
    pub extensions: Vec<String>,
    pub detail: Option<String>,
}

pub struct PrepareOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    /// A pinned build: exact (`8.2.35-1`), release (`8.2.35`) or line (`8.2`).
    pub version: &'a str,
    /// Start the test web server on 8080 (off for a quick re-check).
    pub run_test_server: bool,
}

pub fn run_php_prepare(opts: PrepareOptions) -> Result<PhpPrepareReport> {
    run_php_prepare_with_xdebug(opts, false)
}

/// The optional download must be explicitly requested by the operator.
pub fn run_php_prepare_with_xdebug(
    opts: PrepareOptions,
    download_matching_xdebug: bool,
) -> Result<PhpPrepareReport> {
    let root = inventory::resolve_xampp_root(opts.xampp_root)?;
    let work_root = opts.work_root;
    crate::safety_io::separate(&root, work_root)?;
    crate::safety_io::require_supported_paths(&root, work_root)?;
    let release = release::find_pinned(work_root, opts.version).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "no pinned PHP build matches {}; pin one first (`php release pin {} --approve`)",
            opts.version, opts.version
        ))
    })?;

    let source_apache_sha256 =
        crate::hash::sha256_file(&root.join("apache/conf/extra/httpd-xampp.conf"))?;
    crate::jobs::report_progress("Checking the current PHP");
    let current = inventory::run_php_check(Some(&root), work_root)?;
    if !current.update_supported {
        let blockers: Vec<_> = current
            .findings
            .iter()
            .filter(|f| f.level == FindingLevel::Blocker)
            .map(|f| f.message.clone())
            .collect();
        return Err(MigrateError::GateBlocked(format!(
            "this install can't have its PHP updated: {}",
            blockers.join(" ")
        )));
    }
    let _work = crate::safety_io::operation_lock(work_root)?;

    crate::jobs::report_progress("Extracting the new PHP");
    let prepared = release::download_and_extract(work_root, &release)?;
    let old_php = root.join("php");

    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Copying XAMPP's extra files into the new PHP");
    let source_carry_over = capture_carry_over_source(&old_php)?;
    let (carried_over, left_behind) = carry_over(&old_php, &prepared)?;
    let production_ini = std::fs::read_to_string(old_php.join("php.ini")).map_err(|e| {
        MigrateError::Other(format!(
            "couldn't read {}: {e}",
            old_php.join("php.ini").display()
        ))
    })?;
    std::fs::write(prepared.join("php.ini"), &production_ini)?;

    let test_dir = work_root.join(TEST_DIR);
    reset_dir(&test_dir)?;
    for sub in ["htdocs", "logs", "tmp"] {
        std::fs::create_dir_all(test_dir.join(sub))?;
    }
    let test_ini_path = test_dir.join("php.ini");
    std::fs::write(
        &test_ini_path,
        test_ini(&production_ini, &old_php, &prepared, &test_dir),
    )?;

    let all_enabled = enabled_extensions(&production_ini);
    // One loaded by a full path outside the PHP folder isn't part of the
    // update: PHP keeps loading it from there.
    let (outside_extensions, enabled): (Vec<String>, Vec<String>) = all_enabled
        .iter()
        .cloned()
        .partition(|e| loaded_from_outside(e, &old_php));
    let ext_dir = prepared.join("ext");
    // Extensions windows.php.net doesn't ship (Xdebug, sqlsrv, imagick,
    // APCu, Redis…): within one release line (8.2.x to 8.2.y) the old DLL is
    // built for the same API, so it's copied into the new build. The tests
    // below then load it like every other extension. Across lines it isn't.
    let same_line = match (
        current
            .cli
            .as_ref()
            .and_then(|c| PhpVersion::parse(&c.version)),
        release.php_version(),
    ) {
        (Some(old), Some(new)) => super::extensions::versions_allow_old_ext_copy(&old, &new),
        _ => false,
    };
    let copied_extensions = if same_line {
        copy_missing_extensions(&enabled, &old_php.join("ext"), &ext_dir)?
    } else {
        Vec::new()
    };
    if download_matching_xdebug && !same_line {
        let names: BTreeSet<String> = enabled
            .iter()
            .map(|e| extension_file_name(e))
            .filter(|name| {
                let n = name.to_ascii_lowercase();
                n.starts_with("php_xdebug") && n.ends_with(".dll") && !ext_dir.join(name).is_file()
            })
            .collect();
        if !names.is_empty() {
            crate::jobs::report_progress("Downloading matching Xdebug for the new PHP");
            let dll = super::xdebug::prepare_matching(work_root, &prepared)?;
            std::fs::create_dir_all(&ext_dir)?;
            for name in names {
                std::fs::copy(&dll, ext_dir.join(name))?;
            }
        }
    }
    let missing_extension_files: Vec<String> = enabled
        .iter()
        .map(|e| extension_file_name(e))
        .filter(|f| !ext_dir.join(f).is_file())
        .collect();

    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Starting the new PHP with your php.ini");
    let ini_arg = test_ini_path.to_string_lossy().into_owned();
    // A test instance's Apache runs with its own php folder on PATH in
    // place of the source install's; start from that.
    let base_path = match super::test_instance::InstanceApache::for_root(&root) {
        Some(instance) => instance.path_env(),
        None => std::env::var_os("PATH").unwrap_or_default(),
    };
    let (test_path, path_names_php_folder) = test_path_env(&base_path, &old_php, &prepared);
    let env = inventory::ProbeEnv {
        path: test_path,
        cwd: &test_dir,
    };
    let probe =
        || match inventory::probe_php(&prepared.join("php.exe"), &["-c", &ini_arg], Some(&env)) {
            Ok(c) => (Some(c), None),
            Err(e) => (None, Some(e.to_string())),
        };
    let (mut cli, mut cli_error) = probe();
    // A new release line deprecates settings XAMPP's php.ini sets (PHP 8.4:
    // session.sid_length, session.sid_bits_per_character). Comment those out
    // in the prepared php.ini, never in production's, and test again; any
    // other startup message still blocks.
    let deprecated = cli
        .as_ref()
        .map(|c| deprecated_settings(&c.startup_messages))
        .unwrap_or_default();
    let mut commented_out_settings = Vec::new();
    if !deprecated.is_empty() {
        let (ini, changed) = comment_out_settings(&production_ini, &deprecated, &release.version);
        if !changed.is_empty() {
            std::fs::write(prepared.join("php.ini"), &ini)?;
            std::fs::write(
                &test_ini_path,
                test_ini(&ini, &old_php, &prepared, &test_dir),
            )?;
            commented_out_settings = changed;
            (cli, cli_error) = probe();
        }
    }
    let modules_lost = match (&current.cli, &cli) {
        (Some(old), Some(new)) => modules_lost(&old.extensions, &new.extensions),
        _ => Vec::new(),
    };

    crate::jobs::check_cancelled()?;
    let vc_runtime = installed_vc_runtime();
    let vc_runtime_needed = vc_runtime_needed(&release.build);

    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Checking Apache can load the new PHP");
    let httpd = root.join("apache").join("bin").join("httpd.exe");
    let conf_path = test_dir.join("httpd-test.conf");
    let test_port = choose_test_port(&production_apache_ports(&root), &|port| {
        crate::ports::is_port_free(port) && crate::ports::port_holder(port).is_none()
    });
    let extension_files: Vec<String> = enabled.iter().map(|e| extension_file_name(e)).collect();
    let shared_dlls = shared_dlls(
        &root.join("apache").join("bin"),
        &prepared,
        &extension_files,
    );
    let preload: Vec<String> = shared_dlls
        .iter()
        .filter(|d| d.preload)
        .map(|d| d.name.clone())
        .collect();
    let apache_plan = super::preload::plan(&root, &prepared, &preload)?;
    std::fs::write(
        &conf_path,
        test_httpd_conf(
            &root.join("apache"),
            &prepared,
            &test_dir,
            test_port,
            &apache_plan.test_preloads,
        ),
    )?;
    std::fs::write(test_dir.join("htdocs").join(TEST_PAGE), TEST_PAGE_SOURCE)?;
    let apache_config_test = Some(apache_config_test(&httpd, &env, &conf_path));
    crate::jobs::check_cancelled()?;

    let test_server = if opts.run_test_server && apache_config_test.as_ref().is_some_and(|t| t.ok) {
        crate::jobs::check_cancelled()?;
        crate::jobs::report_progress(&format!(
            "Trying the new PHP on a test web server (127.0.0.1:{test_port})"
        ));
        Some(run_test_server(&httpd, &env, &conf_path, test_port))
    } else {
        None
    };

    let current_version = current.cli.as_ref().map(|c| c.version.clone());
    let line_change = match (
        current_version.as_deref().and_then(PhpVersion::parse),
        release.php_version(),
    ) {
        (Some(a), Some(b)) => a.line() != b.line(),
        _ => false,
    };
    let apache_extensions_lost = match (&current.cli, &test_server) {
        (Some(old), Some(t)) if t.ok => self::modules_lost(&old.extensions, &t.extensions),
        _ => Vec::new(),
    };
    let apache_php_startup_messages =
        php_startup_messages(&test_dir.join("logs").join("php_error_log"));

    let mut report = PhpPrepareReport {
        created_at: Utc::now(),
        xampp_root: root.clone(),
        current_version,
        target_version: release.version.clone(),
        line_change,
        prepared_dir: prepared,
        test_dir,
        carried_over,
        left_behind,
        enabled_extensions: all_enabled,
        copied_extensions,
        outside_extensions,
        missing_extension_files,
        cli,
        cli_error,
        modules_lost,
        commented_out_settings,
        auto_includes_not_tested: auto_include_settings(&production_ini),
        path_names_php_folder,
        apache_extensions_lost,
        apache_php_startup_messages,
        shared_dlls,
        vc_runtime: vc_runtime.map(|(a, b)| format!("{a}.{b}")),
        vc_runtime_needed: vc_runtime_needed.map(|(a, b)| format!("{a}.{b}")),
        apache_config_test,
        test_server,
        findings: Vec::new(),
        ready: false,
    };
    report.findings = findings(&report, &release, &current, &root, opts.run_test_server);
    report.ready = !report
        .findings
        .iter()
        .any(|f| f.level == FindingLevel::Blocker);
    let marker = PreparedMarker {
        test_server_passed: report.test_server.as_ref().is_some_and(|test| test.ok),
        version: release.version.clone(),
        xampp_root: root.clone(),
        from_version: report.current_version.clone().unwrap_or_default(),
        ready: report.ready,
        preload: preload.clone(),
        prepared_at: report.created_at,
        files: Some(crate::file_inventory::FileInventory::capture(
            &report.prepared_dir,
        )?),
        source_ini_sha256: Some(crate::hash::sha256_bytes(production_ini.as_bytes())),
        source_apache_sha256: Some(source_apache_sha256),
        apache_config_sha256: Some(crate::hash::sha256_bytes(apache_plan.after.as_bytes())),
        source_carry_over: Some(source_carry_over),
    };
    marker.verify_source(&root)?;
    crate::safety_io::atomic_write(
        &prepared_marker_path(work_root, &release),
        &serde_json::to_vec_pretty(&marker)?,
    )?;
    Ok(report)
}

/// What the switch needs to know about a prepared build, written next to
/// it (never inside it: the folder becomes the install's `php` folder).
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct PreparedMarker {
    #[serde(default)]
    pub test_server_passed: bool,
    pub version: String,
    /// The install it was prepared for.
    pub xampp_root: PathBuf,
    /// The PHP it was prepared from; the switch refuses if that changed.
    pub from_version: String,
    pub ready: bool,
    /// DLLs to `LoadFile` before PHP (see `SharedDll`).
    pub preload: Vec<String>,
    pub prepared_at: DateTime<Utc>,
    #[serde(default)]
    pub files: Option<crate::file_inventory::FileInventory>,
    #[serde(default)]
    pub source_ini_sha256: Option<String>,
    #[serde(default)]
    pub source_apache_sha256: Option<String>,
    /// Exact reconciled configuration whose PHP preloads were tested.
    #[serde(default)]
    pub apache_config_sha256: Option<String>,
    /// Source non-build files, including shared extras directories. Compare
    /// the whole set so newly added packages/logs cannot be silently lost.
    #[serde(default)]
    pub source_carry_over: Option<std::collections::BTreeMap<PathBuf, (u64, String)>>,
}

impl PreparedMarker {
    pub(crate) fn verify_files(&self, dir: &Path) -> Result<()> {
        let files = self
            .files
            .as_ref()
            .filter(|f| f.schema_version == 1 && !f.files.is_empty())
            .ok_or_else(|| {
                MigrateError::GateBlocked(
                    "PHP was prepared without file hashes; prepare it again".into(),
                )
            })?;
        files.verify(dir).map_err(|_| {
            MigrateError::GateBlocked(
                "prepared PHP files changed or are incomplete; prepare it again".into(),
            )
        })?;
        Ok(())
    }

    pub(crate) fn verify_source(&self, root: &Path) -> Result<()> {
        let expected = self.source_carry_over.as_ref().ok_or_else(|| {
            MigrateError::GateBlocked(
                "PHP preparation has no source extras inventory; prepare PHP again".into(),
            )
        })?;
        if &capture_carry_over_source(&root.join("php"))? != expected {
            return Err(MigrateError::GateBlocked(
                "PHP packages, extras or other non-build files changed since preparation; prepare PHP again before switching so those changes are preserved".into()
            ));
        }
        for (rel, expected) in [
            ("php/php.ini", &self.source_ini_sha256),
            (
                "apache/conf/extra/httpd-xampp.conf",
                &self.source_apache_sha256,
            ),
        ] {
            let actual = crate::hash::sha256_file(&root.join(rel))?;
            if expected.as_deref() != Some(actual.as_str()) {
                return Err(MigrateError::GateBlocked(format!(
                    "{rel} changed since preparation, or its hash was not recorded; prepare PHP again"
                )));
            }
        }
        Ok(())
    }
}

pub fn prepared_marker_path(work_root: &Path, release: &PhpRelease) -> PathBuf {
    let dir = release::extracted_dir(work_root, release);
    let mut name = dir.as_os_str().to_owned();
    name.push(".prepared.json");
    PathBuf::from(name)
}

pub fn load_prepared_marker(work_root: &Path, release: &PhpRelease) -> Option<PreparedMarker> {
    serde_json::from_slice(&std::fs::read(prepared_marker_path(work_root, release)).ok()?).ok()
}

pub fn write_php_prepare_report(report: &PhpPrepareReport, work_root: &Path) -> Result<PathBuf> {
    let dir = work_root.join("reports");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("php-prepare.json");
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(report)?)?;
    Ok(path)
}

fn reset_dir(dir: &Path) -> Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    std::fs::create_dir_all(dir)?;
    Ok(())
}

/// Which top-level entries of the old `php` folder to copy into the new
/// one: everything the new build doesn't have, except the old build's own
/// top-level DLLs, programs and libraries (P0 findings) and `php.ini`,
/// which is copied separately. Names compare case-insensitively.
pub(crate) fn carry_over_plan(
    old_entries: &[(String, bool)],
    new_names: &BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    let mut carry = Vec::new();
    let mut leave = Vec::new();
    for (name, is_dir) in old_entries {
        let lower = name.to_ascii_lowercase();
        if new_names.contains(&lower) || lower == "php.ini" {
            continue;
        }
        let build_file = !is_dir
            && [".dll", ".exe", ".lib"]
                .iter()
                .any(|ext| lower.ends_with(ext));
        if build_file {
            leave.push(name.clone());
        } else {
            carry.push(name.clone());
        }
    }
    carry.sort();
    leave.sort();
    (carry, leave)
}

fn carry_over(old_php: &Path, new_php: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let new_names: BTreeSet<String> = std::fs::read_dir(new_php)?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|e| e.file_name().to_string_lossy().to_ascii_lowercase())
        .collect();
    let old_entries: Vec<(String, bool)> = std::fs::read_dir(old_php)?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|e| {
            let is_dir = e.file_type()?.is_dir();
            Ok((e.file_name().to_string_lossy().into_owned(), is_dir))
        })
        .collect::<std::io::Result<_>>()?;
    let (mut carry, leave) = carry_over_plan(&old_entries, &new_names);
    for name in &carry {
        copy_tree(&old_php.join(name), &new_php.join(name))?;
    }
    // Folders both have (XAMPP's `extras` holds browscap.ini, which php.ini
    // points at and PHP can't start without, and the MIB files Apache's
    // config points at): add what only the old one has, never overwrite.
    for (name, is_dir) in &old_entries {
        let lower = name.to_ascii_lowercase();
        if *is_dir && new_names.contains(&lower) && !BUILD_DIRS.contains(&lower.as_str()) {
            let added = fill_missing(&old_php.join(name), &new_php.join(name))?;
            if added > 0 {
                carry.push(format!(
                    "{name} ({} the new build doesn't have)",
                    crate::plural(added as usize, "file")
                ));
            }
        }
    }
    Ok((carry, leave))
}

/// Folders that belong to the PHP build itself: old files in them are for
/// the old PHP and must not be mixed into the new one.
const BUILD_DIRS: &[&str] = &["ext", "lib", "dev"];

/// Protect all non-build source data, including shared directories whose
/// vendor files win during merging. This deliberately requires a fresh
/// preparation after any edit in those directories, even a vendor collision.
pub(crate) fn capture_carry_over_source(
    php: &Path,
) -> Result<std::collections::BTreeMap<PathBuf, (u64, String)>> {
    let runtime = runtime_paths(php)?;
    let mut files = std::collections::BTreeMap::new();
    let walk = walkdir::WalkDir::new(php)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| {
            !(entry.depth() == 1
                && entry.file_type().is_dir()
                && BUILD_DIRS.contains(
                    &entry
                        .file_name()
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .as_str(),
                ))
        });
    for entry in walk {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        if entry.path_is_symlink() {
            return Err(MigrateError::GateBlocked(format!(
                "PHP source extras contain a link: {}; review it before preparing PHP",
                entry.path().display()
            )));
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if entry.depth() == 1
            && (name == "php.ini"
                || [".dll", ".exe", ".lib"]
                    .iter()
                    .any(|ext| name.ends_with(ext)))
        {
            continue;
        }
        let path = entry
            .path()
            .strip_prefix(php)
            .map_err(|e| MigrateError::Other(e.to_string()))?
            .to_owned();
        if runtime.iter().any(|p| {
            let path = path
                .to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase();
            let p = p.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
            path == p || path.starts_with(&format!("{p}/"))
        }) {
            continue;
        }
        files.insert(
            path,
            (
                entry
                    .metadata()
                    .map_err(|e| MigrateError::Other(e.to_string()))?
                    .len(),
                crate::hash::sha256_file(entry.path())?,
            ),
        );
    }
    Ok(files)
}

/// Runtime files are refreshed after Apache stops, rather than frozen at Prepare.
fn runtime_paths(php: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = vec![PathBuf::from("logs")];
    let ini = match std::fs::read_to_string(php.join("php.ini")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(paths),
        Err(e) => return Err(e.into()),
    };
    let forms = dir_reference_forms(php);
    for line in ini
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with([';', '#']))
    {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if ![
            "error_log",
            "session.save_path",
            "upload_tmp_dir",
            "sys_temp_dir",
            "xdebug.log",
            "xdebug.output_dir",
            "mail.log",
            "opcache.file_cache",
            "soap.wsdl_cache_dir",
        ]
        .contains(&key.as_str())
        {
            continue;
        }
        let value = value.trim();
        let value = if let Some(quote) = value.chars().next().filter(|c| matches!(c, '\'' | '"')) {
            value[1..].split(quote).next().unwrap_or_default()
        } else {
            value.split(';').next().unwrap_or_default().trim()
        };
        // PHP supports "N;MODE;path" for session storage.
        let value = if key == "session.save_path" {
            value.rsplit(';').next().unwrap_or(value)
        } else {
            value
        };
        let value = value.replace('\\', "/");
        let Some(relative) = forms.iter().find_map(|form| {
            let form = form.replace('\\', "/");
            value
                .get(..form.len())
                .filter(|prefix| prefix.eq_ignore_ascii_case(&form))
                .and_then(|_| value.get(form.len()..))
                .and_then(|rest| rest.strip_prefix('/'))
        }) else {
            continue;
        };
        let rel = PathBuf::from(relative);
        if rel.as_os_str().is_empty()
            || !rel
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            || relative
                .split('/')
                .next()
                .is_some_and(|top| BUILD_DIRS.contains(&top.to_ascii_lowercase().as_str()))
            || relative.eq_ignore_ascii_case("php.ini")
            || [".exe", ".dll", ".lib"]
                .iter()
                .any(|ext| relative.to_ascii_lowercase().ends_with(ext))
        {
            return Err(MigrateError::GateBlocked(format!("{key} points at PHP program/configuration files; move its runtime output before preparing PHP")));
        }
        paths.push(rel);
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

pub(crate) fn refresh_runtime_files(php: &Path, incoming: &Path) -> Result<()> {
    let paths = runtime_paths(php)?;
    for rel in paths {
        let from = php.join(&rel);
        let to = incoming.join(&rel);
        // Validate every source and destination ancestor before deletion or copying.
        for base in [php, incoming] {
            let mut path = base.to_path_buf();
            for part in rel.components() {
                path.push(part);
                if std::fs::symlink_metadata(&path).is_ok_and(|m| {
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::MetadataExt;
                        m.file_attributes() & 0x400 != 0
                    }
                    #[cfg(not(windows))]
                    {
                        m.file_type().is_symlink()
                    }
                }) {
                    return Err(MigrateError::GateBlocked(format!(
                        "runtime path contains a link: {}",
                        path.display()
                    )));
                }
            }
        }
        if to.is_dir() {
            std::fs::remove_dir_all(&to)?;
        } else if to.exists() {
            std::fs::remove_file(&to)?;
        }
        if from.exists() {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            copy_tree(&from, &to)?;
        }
    }
    Ok(())
}

/// Copies files under `from` that don't exist under `to`. Returns how many.
fn fill_missing(from: &Path, to: &Path) -> Result<usize> {
    let mut added = 0;
    for entry in walkdir::WalkDir::new(from).min_depth(1) {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        if entry.path_is_symlink() {
            return Err(MigrateError::GateBlocked(format!(
                "{} is a link; copy it by hand if it's needed",
                entry.path().display()
            )));
        }
        let rel = entry
            .path()
            .strip_prefix(from)
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        let dest = to.join(rel);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&dest)?;
        } else if !dest.exists() {
            crate::component_swap::copy_with_retry(
                entry.path(),
                &dest,
                crate::component_swap::FILE_LOCK_TIMEOUT,
            )?;
            added += 1;
        }
    }
    Ok(added)
}

/// Copies a file or folder. Symlinks and junctions are refused: the old
/// `php` folder is read-only input here and a link could point anywhere.
pub(crate) fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        return Err(MigrateError::GateBlocked(format!(
            "{} is a link; copy it by hand if it's needed",
            from.display()
        )));
    }
    if meta.is_file() {
        crate::component_swap::copy_with_retry(from, to, crate::component_swap::FILE_LOCK_TIMEOUT)?;
        return Ok(());
    }
    for entry in walkdir::WalkDir::new(from) {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        if entry.path_is_symlink() {
            return Err(MigrateError::GateBlocked(format!(
                "{} is a link; copy it by hand if it's needed",
                entry.path().display()
            )));
        }
        let rel = entry
            .path()
            .strip_prefix(from)
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        let dest = to.join(rel);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&dest)?;
        } else {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            crate::component_swap::copy_with_retry(
                entry.path(),
                &dest,
                crate::component_swap::FILE_LOCK_TIMEOUT,
            )?;
        }
    }
    Ok(())
}

/// Active `extension=` and `zend_extension=` values, in order.
pub(crate) fn enabled_extensions(ini: &str) -> Vec<String> {
    ini.lines()
        .filter_map(|line| {
            let line = line.split(';').next()?.trim();
            let (key, value) = line.split_once('=')?;
            let key = key.trim().to_ascii_lowercase();
            (key == "extension" || key == "zend_extension")
                .then(|| value.trim().trim_matches('"').trim().to_string())
                .filter(|v| !v.is_empty())
        })
        .collect()
}

/// An `extension=` value that is a full path (`C:\tools\php_x.dll`,
/// `C:/tools/php_x.dll` or `\\server\…`) to a file that exists outside the
/// PHP folder `old_php`. PHP loads it from there before and after the
/// update, so it isn't looked for in `ext`.
fn loaded_from_outside(value: &str, old_php: &Path) -> bool {
    let path = Path::new(value);
    if !path.is_absolute() || !path.is_file() {
        return false;
    }
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    !canonical(path).starts_with(canonical(old_php))
}

/// Copies each enabled extension's DLL that `new_ext` lacks and `old_ext`
/// has. Never replaces a file the new build ships. Returns the file names
/// copied, sorted and without repeats.
fn copy_missing_extensions(
    enabled: &[String],
    old_ext: &Path,
    new_ext: &Path,
) -> Result<Vec<String>> {
    let mut copied = BTreeSet::new();
    for file in enabled.iter().map(|e| extension_file_name(e)) {
        let from = old_ext.join(&file);
        let to = new_ext.join(&file);
        if to.exists() || !from.is_file() {
            continue;
        }
        std::fs::create_dir_all(new_ext)?;
        std::fs::copy(&from, &to).map_err(|e| {
            MigrateError::Other(format!(
                "couldn't copy {} into the new PHP: {e}",
                from.display()
            ))
        })?;
        copied.insert(file);
    }
    Ok(copied.into_iter().collect())
}

/// The DLL an `extension=` value names: `curl` → `php_curl.dll`,
/// `php_openssl.dll` → itself, a path → its file name.
pub(crate) fn extension_file_name(value: &str) -> String {
    let name = value
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(value)
        .to_string();
    if name.to_ascii_lowercase().ends_with(".dll") {
        name
    } else if name.to_ascii_lowercase().starts_with("php_") {
        format!("{name}.dll")
    } else {
        format!("php_{name}.dll")
    }
}

/// Production's `php.ini` for testing, as it would behave once the prepared
/// folder is the `php` folder:
/// - every reference to the old `php` folder in an active line (absolute
///   `D:/xampp/php/...`, or drive-relative `\xampp\php\...`, which would
///   otherwise resolve against whatever drive the test runs from) points at
///   the prepared folder;
/// - the directives in `TEST_PATH_DIRECTIVES` are commented out and set
///   again at the top of `[PHP]`, so logs, sessions and uploads go to the
///   test folder;
/// - the directives in `TEST_DISABLED_DIRECTIVES` are commented out and set
///   empty, so testing never runs the operator's prepend/append files.
pub(crate) fn test_ini(
    production: &str,
    old_php: &Path,
    prepared: &Path,
    test_dir: &Path,
) -> String {
    let fwd = |p: &Path| p.display().to_string().replace('\\', "/");
    let old_forms = dir_reference_forms(old_php);
    let prepared_fwd = fwd(prepared);
    let overrides = [
        ("extension_dir", fwd(&prepared.join("ext"))),
        (
            "error_log",
            fwd(&test_dir.join("logs").join("php_error_log")),
        ),
        ("session.save_path", fwd(&test_dir.join("tmp"))),
        ("upload_tmp_dir", fwd(&test_dir.join("tmp"))),
        ("sys_temp_dir", fwd(&test_dir.join("tmp"))),
        (
            "sendmail_path",
            fwd(&test_dir.join("logs").join("mail-disabled")),
        ),
        ("opcache.file_cache", fwd(&test_dir.join("tmp"))),
        ("xdebug.log", fwd(&test_dir.join("logs").join("xdebug.log"))),
        ("xdebug.output_dir", fwd(&test_dir.join("tmp"))),
        ("mail.log", fwd(&test_dir.join("logs").join("mail.log"))),
        ("soap.wsdl_cache_dir", fwd(&test_dir.join("tmp"))),
    ];
    let block: String = std::iter::once(
        "; xampp-toolbox test settings: paths redirected away from the XAMPP folder".to_string(),
    )
    .chain(overrides.iter().map(|(k, v)| format!("{k} = \"{v}\"")))
    .chain(std::iter::once(
        "; xampp-toolbox test settings: your prepend/append files are not run while testing"
            .to_string(),
    ))
    .chain(
        TEST_DISABLED_DIRECTIVES
            .iter()
            .map(|k| format!("{k} = \"\"")),
    )
    .map(|l| l + "\n")
    .collect();

    let mut out = String::new();
    let mut inserted = false;
    for line in production.lines() {
        let trimmed = line.trim();
        let key = trimmed
            .split_once('=')
            .filter(|_| !trimmed.starts_with(';'))
            .map(|(k, _)| k.trim().to_ascii_lowercase());
        match key.as_deref() {
            Some(k)
                if TEST_PATH_DIRECTIVES.contains(&k) || TEST_DISABLED_DIRECTIVES.contains(&k) =>
            {
                out.push(';');
                out.push_str(line);
                out.push('\n');
            }
            Some(_) => {
                out.push_str(&rewrite_dir_references(line, &old_forms, &prepared_fwd));
                out.push('\n');
            }
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !inserted && trimmed.eq_ignore_ascii_case("[php]") {
            out.push_str(&block);
            inserted = true;
        }
    }
    if !inserted {
        out = format!("{block}{out}");
    }
    out
}

/// The active, non-empty `auto_prepend_file` / `auto_append_file` settings
/// in `ini`, as `directive = value` (the last one of each wins, as in PHP).
pub(crate) fn auto_include_settings(ini: &str) -> Vec<String> {
    let mut found: Vec<(String, String)> = Vec::new();
    for line in ini.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with(';') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if !TEST_DISABLED_DIRECTIVES.contains(&key.as_str()) {
            continue;
        }
        let value = value.trim();
        let value = match value.strip_prefix('"') {
            Some(rest) => rest.split('"').next().unwrap_or_default(),
            None => value.split(';').next().unwrap_or_default().trim(),
        };
        found.retain(|(k, _)| *k != key);
        // PHP's ini parser reads a bare `none` as an empty value.
        if !value.is_empty() && !value.eq_ignore_ascii_case("none") {
            found.push((key, value.to_string()));
        }
    }
    found
        .into_iter()
        .map(|(k, v)| format!("{k} = {v}"))
        .collect()
}

/// Lower-case ways an ini file can name `dir`: with its drive and either
/// slash, and drive-relative (`\xampp\php`) with either slash. Longest first.
pub(crate) fn dir_reference_forms(dir: &Path) -> Vec<String> {
    let back = dir
        .display()
        .to_string()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let back = back.trim_end_matches('\\').to_string();
    let mut forms = vec![back.clone(), back.replace('\\', "/")];
    if let Some((drive, rest)) = back.split_once(':') {
        if drive.len() == 1 && rest.starts_with('\\') {
            forms.push(rest.to_string());
            forms.push(rest.replace('\\', "/"));
        }
    }
    forms
}

/// Replaces each reference to a folder (one of `forms`) with `replacement`,
/// case-insensitively, only where the match ends at a path boundary
/// (`\xampp\php\PEAR` matches, `\xampp\phpMyAdmin` doesn't). A
/// drive-relative form right after a drive letter belongs to another drive
/// (`C:\xampp\php` when the install is on D:) and is left alone.
pub(crate) fn rewrite_dir_references(line: &str, forms: &[String], replacement: &str) -> String {
    // ASCII lowercasing keeps byte offsets identical to `line`.
    let lower = line.to_ascii_lowercase();
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    'scan: while i < line.len() {
        for form in forms {
            if lower[i..].starts_with(form.as_str()) {
                let end = i + form.len();
                let at_boundary = end == line.len()
                    || matches!(
                        bytes[end],
                        b'\\' | b'/' | b'"' | b'\'' | b';' | b' ' | b'\t'
                    );
                // A path starts after a quote, space, `=`, `;`, `,` or `(`,
                // not inside another path (`.../staged/xampp-8.2.12/xampp/...`)
                // or after a drive letter (`C:\xampp` when the install is on D:).
                let starts_path = i == 0
                    || matches!(
                        bytes[i - 1],
                        b'"' | b'\'' | b' ' | b'\t' | b'=' | b';' | b',' | b'('
                    );
                if at_boundary && starts_path {
                    out.push_str(replacement);
                    i = end;
                    continue 'scan;
                }
            }
        }
        let ch = line[i..].chars().next().expect("in bounds");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// `PATH` for running the prepared PHP as it will run once installed: each
/// entry naming the old `php` folder now names the prepared one. Windows
/// finds PHP's supporting DLLs (the ones `ext\` DLLs need) through `PATH`,
/// so testing with the old entry would load the old build's DLLs. If
/// `PATH` doesn't name the `php` folder, it's left as is: production won't
/// find them there either, and the test should fail the same way.
pub(crate) fn test_path_env(
    path: &std::ffi::OsStr,
    old_php: &Path,
    prepared: &Path,
) -> (std::ffi::OsString, bool) {
    let old = normalize_path_entry(&old_php.display().to_string());
    let mut replaced = false;
    let entries: Vec<PathBuf> = std::env::split_paths(path)
        .map(|entry| {
            if normalize_path_entry(&entry.display().to_string()) == old {
                replaced = true;
                prepared.to_path_buf()
            } else {
                entry
            }
        })
        .collect();
    let joined = std::env::join_paths(entries).unwrap_or_else(|_| path.to_os_string());
    (joined, replaced)
}

fn normalize_path_entry(s: &str) -> String {
    s.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// A DLL in the new PHP's folder that Apache ships too, or that PHP needs
/// and Apache doesn't have. Apache doesn't search PHP's folder (XAMPP doesn't
/// put it on `PATH`); Windows looks in the program's own folder
/// (`apache\bin`) first. So PHP gets Apache's copy, or none, unless PHP's
/// is loaded first. P3 found XAMPP 8.2.12's `libssh2` and `nghttp2` too old
/// for PHP 8.2.35's curl; P6 found that curl also needs `brotlidec.dll`,
/// which XAMPP's Apache doesn't ship.
#[derive(Debug, Clone, Serialize)]
pub struct SharedDll {
    pub name: String,
    /// Whether `apache\bin` has a copy.
    #[serde(default)]
    pub in_apache: bool,
    pub apache_version: Option<String>,
    pub php_version: Option<String>,
    /// PHP or one of its enabled extensions imports it (directly or not).
    #[serde(default)]
    pub needed: bool,
    /// Loaded before PHP (`LoadFile`): PHP's copy is newer, or Apache has
    /// none and PHP needs it. Never done when Apache's is newer: that would
    /// downgrade what Apache's own modules (mod_ssl) use.
    pub preload: bool,
}

pub(crate) type FileVersion = (u16, u16, u16, u16);

/// PHP's own modules, and the DLLs XAMPP's `httpd-xampp.conf` already loads
/// with `LoadFile`: never preloaded again.
const PHP_CORE_DLLS: &[&str] = &[
    "php8ts.dll",
    "php8apache2_4.dll",
    "php8phpdbg.dll",
    "libpq.dll",
    "libsqlite3.dll",
];

/// The DLLs in `prepared` (and Apache's copies) that matter for loading
/// this PHP under Apache, with what to preload. `extension_files` are the
/// enabled extensions' DLLs in `prepared\ext`. Preloads are in dependency
/// order: a DLL comes after the ones it imports.
pub(crate) fn shared_dlls(
    apache_bin: &Path,
    prepared: &Path,
    extension_files: &[String],
) -> Vec<SharedDll> {
    // Lower-case name → name as the file is spelt, for PHP's root folder.
    let in_prepared: std::collections::BTreeMap<String, String> = std::fs::read_dir(prepared)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.to_ascii_lowercase().ends_with(".dll"))
                .map(|n| (n.to_ascii_lowercase(), n))
                .collect()
        })
        .unwrap_or_default();
    let mut imports_of: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    let mut needed = std::collections::BTreeSet::new();
    let mut queue: Vec<PathBuf> = ["php8ts.dll", "php8apache2_4.dll"]
        .iter()
        .map(|n| prepared.join(n))
        .chain(extension_files.iter().map(|f| prepared.join("ext").join(f)))
        .collect();
    while let Some(file) = queue.pop() {
        let imports: Vec<String> = pe_imports(&file)
            .into_iter()
            .filter(|i| in_prepared.contains_key(i))
            .collect();
        for i in &imports {
            if needed.insert(i.clone()) {
                queue.push(prepared.join(&in_prepared[i]));
            }
        }
        if let Some(name) = file.file_name() {
            imports_of.insert(name.to_string_lossy().to_ascii_lowercase(), imports);
        }
    }

    let mut out: Vec<SharedDll> = in_prepared
        .iter()
        .filter(|(lower, _)| !PHP_CORE_DLLS.contains(&lower.as_str()))
        .filter(|(lower, name)| needed.contains(*lower) || apache_bin.join(name).is_file())
        .map(|(lower, name)| {
            let in_apache = apache_bin.join(name).is_file();
            let apache = in_apache
                .then(|| file_version(&apache_bin.join(name)))
                .flatten();
            let php = file_version(&prepared.join(name));
            let needed = needed.contains(lower);
            SharedDll {
                preload: should_preload(in_apache, apache, php, needed),
                in_apache,
                apache_version: apache.map(format_version),
                php_version: php.map(format_version),
                needed,
                name: name.clone(),
            }
        })
        .collect();
    order_by_dependencies(&mut out, &imports_of);
    out
}

pub(crate) fn should_preload(
    in_apache: bool,
    apache: Option<FileVersion>,
    php: Option<FileVersion>,
    needed: bool,
) -> bool {
    if !in_apache {
        return needed;
    }
    matches!((apache, php), (Some(a), Some(p)) if p > a)
}

/// Puts each DLL after the ones it imports (from `imports_of`, keyed by
/// lower-case name), keeping name order otherwise. `LoadFile` needs that:
/// a DLL loaded before its own dependency would pick up Apache's copy, or
/// fail to load.
pub(crate) fn order_by_dependencies(
    dlls: &mut Vec<SharedDll>,
    imports_of: &std::collections::BTreeMap<String, Vec<String>>,
) {
    let mut remaining: Vec<SharedDll> = std::mem::take(dlls);
    while !remaining.is_empty() {
        let placed: std::collections::BTreeSet<String> =
            dlls.iter().map(|d| d.name.to_ascii_lowercase()).collect();
        let pending: std::collections::BTreeSet<String> = remaining
            .iter()
            .map(|d| d.name.to_ascii_lowercase())
            .collect();
        // The first DLL none of whose imports are still waiting; a cycle
        // (shouldn't happen) falls back to name order.
        let next = remaining
            .iter()
            .position(|d| {
                imports_of
                    .get(&d.name.to_ascii_lowercase())
                    .is_none_or(|imports| {
                        imports
                            .iter()
                            .all(|i| placed.contains(i) || !pending.contains(i))
                    })
            })
            .unwrap_or(0);
        dlls.push(remaining.remove(next));
    }
}

/// The DLL names (lower case) a PE file imports through its import table.
/// Empty if the file is missing or isn't a PE file this can read.
pub(crate) fn pe_imports(path: &Path) -> Vec<String> {
    std::fs::read(path)
        .map(|data| pe_imports_from(&data))
        .unwrap_or_default()
}

pub(crate) fn pe_imports_from(data: &[u8]) -> Vec<String> {
    let u16_at = |o: usize| data.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| {
        data.get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let parse = || -> Option<Vec<String>> {
        if data.get(0..2)? != b"MZ" {
            return None;
        }
        let pe = u32_at(0x3C)? as usize;
        if data.get(pe..pe + 4)? != b"PE\0\0" {
            return None;
        }
        let sections = u16_at(pe + 6)? as usize;
        let optional_size = u16_at(pe + 20)? as usize;
        let optional = pe + 24;
        let directories = optional
            + match u16_at(optional)? {
                0x20B => 112,
                0x10B => 96,
                _ => return None,
            };
        let import_rva = u32_at(directories + 8)? as usize;
        if import_rva == 0 {
            return Some(Vec::new());
        }
        let section_table = optional + optional_size;
        let to_offset = |rva: usize| -> Option<usize> {
            (0..sections).find_map(|i| {
                let s = section_table + i * 40;
                let virtual_size = u32_at(s + 8)? as usize;
                let virtual_address = u32_at(s + 12)? as usize;
                let raw_size = u32_at(s + 16)? as usize;
                let raw_pointer = u32_at(s + 20)? as usize;
                (rva >= virtual_address && rva < virtual_address + virtual_size.max(raw_size))
                    .then(|| rva - virtual_address + raw_pointer)
            })
        };
        let mut out = Vec::new();
        let mut descriptor = to_offset(import_rva)?;
        // A descriptor is 20 bytes; the table ends with an all-zero one.
        for _ in 0..1024 {
            let name_rva = u32_at(descriptor + 12)? as usize;
            if name_rva == 0 {
                break;
            }
            let start = to_offset(name_rva)?;
            let len = data.get(start..)?.iter().take(260).position(|&b| b == 0)?;
            out.push(String::from_utf8_lossy(&data[start..start + len]).to_ascii_lowercase());
            descriptor += 20;
        }
        Some(out)
    };
    parse().unwrap_or_default()
}

fn format_version(v: FileVersion) -> String {
    format!("{}.{}.{}.{}", v.0, v.1, v.2, v.3)
}

/// The fixed file version from a DLL's version resource, or `None` if it
/// has none.
#[cfg(windows)]
pub(crate) fn file_version(path: &Path) -> Option<FileVersion> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
    };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the calls; `buf` is
    // sized from GetFileVersionInfoSizeW; VerQueryValueW returns a pointer
    // into `buf`, read only while `buf` is alive and only after checking
    // the length covers a VS_FIXEDFILEINFO.
    unsafe {
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, buf.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut info: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        let root: [u16; 2] = [b'\\' as u16, 0];
        if VerQueryValueW(buf.as_ptr().cast(), root.as_ptr(), &mut info, &mut len) == 0
            || info.is_null()
            || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let fixed = &*(info as *const VS_FIXEDFILEINFO);
        if fixed.dwSignature != 0xFEEF04BD {
            return None;
        }
        Some((
            (fixed.dwFileVersionMS >> 16) as u16,
            (fixed.dwFileVersionMS & 0xFFFF) as u16,
            (fixed.dwFileVersionLS >> 16) as u16,
            (fixed.dwFileVersionLS & 0xFFFF) as u16,
        ))
    }
}

#[cfg(not(windows))]
pub(crate) fn file_version(_path: &Path) -> Option<FileVersion> {
    None
}

/// The test web server's PHP log (a fresh file in the test folder), without
/// the timestamps. At most 20 lines.
fn php_startup_messages(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|l| match l.split_once("] ") {
            Some((stamp, rest)) if stamp.starts_with('[') => rest.trim(),
            _ => l.trim(),
        })
        .filter(|l| !l.is_empty())
        .take(20)
        .map(str::to_string)
        .collect()
}

/// Setting names from `<name> INI setting is deprecated` startup messages,
/// lower-cased, without duplicates.
pub(crate) fn deprecated_settings(messages: &[String]) -> Vec<String> {
    let re = regex::Regex::new(r"(?i)\b([a-z0-9_.]+) INI setting is deprecated").unwrap();
    let mut out: Vec<String> = messages
        .iter()
        .flat_map(|m| {
            re.captures_iter(m)
                .map(|c| c[1].to_ascii_lowercase())
                .collect::<Vec<_>>()
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Comments out the active lines setting any of `names`, saying why.
/// Returns the new text and the names actually found.
pub(crate) fn comment_out_settings(
    ini: &str,
    names: &[String],
    version: &str,
) -> (String, Vec<String>) {
    // Keep the file's own line endings (XAMPP's php.ini uses CRLF).
    let eol = if ini.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::new();
    let mut changed = Vec::new();
    for line in ini.lines() {
        let trimmed = line.trim_start();
        let key = trimmed
            .split_once('=')
            .filter(|_| !trimmed.starts_with(';'))
            .map(|(k, _)| k.trim().to_ascii_lowercase());
        match key {
            Some(k) if names.contains(&k) => {
                out.push_str(&format!(
                    "; Deprecated in PHP {version}; commented out by xampp-toolbox's PHP update:{eol};{line}{eol}"
                ));
                if !changed.contains(&k) {
                    changed.push(k);
                }
            }
            _ => {
                out.push_str(line);
                out.push_str(eol);
            }
        }
    }
    if !ini.ends_with('\n') {
        out.truncate(out.len() - eol.len().min(out.len()));
    }
    (out, changed)
}

/// Modules the old PHP had that the new one doesn't (case-insensitive).
pub(crate) fn modules_lost(old: &[String], new: &[String]) -> Vec<String> {
    let new: BTreeSet<String> = new.iter().map(|m| m.to_ascii_lowercase()).collect();
    let mut lost: Vec<String> = old
        .iter()
        .filter(|m| !new.contains(&m.to_ascii_lowercase()))
        .cloned()
        .collect();
    lost.sort();
    lost
}

/// Minimum VC++ runtime (major, minor) for a windows.php.net build type.
pub(crate) fn vc_runtime_needed(build: &str) -> Option<(u32, u32)> {
    if build.contains("vs17") {
        Some((14, 30))
    } else if build.contains("vs16") {
        Some((14, 20))
    } else if build.contains("vc15") {
        Some((14, 10))
    } else {
        None
    }
}

pub(crate) fn parse_file_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// File version of the system `vcruntime140.dll` (read-only).
fn installed_vc_runtime() -> Option<(u32, u32)> {
    let out = crate::platform::output_with_timeout(
        crate::platform::command("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-Item \"$env:SystemRoot\\System32\\vcruntime140.dll\").VersionInfo.FileVersion",
        ]),
        crate::platform::PROBE_TIMEOUT,
    )
    .ok()?;
    parse_file_version(&String::from_utf8_lossy(&out.stdout))
}

/// A config that only reads from production (`httpd.exe`, a few modules,
/// `mime.types`) and writes only into `test_dir`.
pub(crate) fn test_httpd_conf(
    apache_dir: &Path,
    prepared: &Path,
    test_dir: &Path,
    port: u16,
    preload: &[String],
) -> String {
    let fwd = |p: &Path| p.display().to_string().replace('\\', "/");
    let mut conf = String::new();
    conf.push_str("# Generated by xampp-toolbox to test a new PHP. Reads production's Apache\n");
    conf.push_str("# files; writes only into this folder.\n");
    conf.push_str(&format!("ServerRoot \"{}\"\n", fwd(test_dir)));
    conf.push_str(&format!("Listen 127.0.0.1:{port}\n"));
    conf.push_str("ServerName localhost\n");
    for (name, file) in TEST_APACHE_MODULES {
        conf.push_str(&format!(
            "LoadModule {name} \"{}\"\n",
            fwd(&apache_dir.join("modules").join(file))
        ));
    }
    // PHP's copies of DLLs Apache has older or lacks, loaded first so PHP's
    // extensions bind to them (see `SharedDll`).
    for dll in
        preload
            .iter()
            .map(String::as_str)
            .chain(["php8ts.dll", "libpq.dll", "libsqlite3.dll"])
    {
        conf.push_str(&format!("LoadFile \"{}\"\n", fwd(&prepared.join(dll))));
    }
    conf.push_str(&format!(
        "LoadModule php_module \"{}\"\n",
        fwd(&prepared.join("php8apache2_4.dll"))
    ));
    conf.push_str(&format!("PHPINIDir \"{}\"\n", fwd(test_dir)));
    conf.push_str(&format!(
        "TypesConfig \"{}\"\n",
        fwd(&apache_dir.join("conf").join("mime.types"))
    ));
    conf.push_str(&format!(
        "ErrorLog \"{}\"\n",
        fwd(&test_dir.join("logs").join("error.log"))
    ));
    conf.push_str(&format!(
        "PidFile \"{}\"\n",
        fwd(&test_dir.join("logs").join("httpd.pid"))
    ));
    let htdocs = fwd(&test_dir.join("htdocs"));
    conf.push_str(&format!("DocumentRoot \"{htdocs}\"\n"));
    conf.push_str(&format!(
        "<Directory \"{htdocs}\">\n    Require all granted\n</Directory>\n"
    ));
    conf.push_str("DirectoryIndex index.php index.html\n");
    conf.push_str(
        "<FilesMatch \"\\.php$\">\n    SetHandler application/x-httpd-php\n</FilesMatch>\n",
    );
    conf
}

pub(crate) fn apache_config_test(
    httpd: &Path,
    env: &inventory::ProbeEnv,
    conf: &Path,
) -> CommandOutcome {
    let test_dir = env.cwd;
    apache_config_output(
        crate::platform::command(httpd)
            .args([
                "-t",
                "-d",
                &test_dir.to_string_lossy(),
                "-f",
                &conf.to_string_lossy(),
            ])
            .current_dir(test_dir)
            .env("PATH", &env.path),
        crate::platform::SHORT_TIMEOUT,
    )
}

fn apache_config_output(command: &mut std::process::Command, timeout: Duration) -> CommandOutcome {
    match crate::platform::output_with_timeout(command, timeout) {
        Ok(out) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
            .trim()
            .to_string();
            CommandOutcome {
                ok: out.status.success() && text.contains("Syntax OK"),
                output: text,
            }
        }
        Err(e) => CommandOutcome {
            ok: false,
            output: format!("Apache configuration probe failed: {e}"),
        },
    }
}

#[derive(serde::Deserialize)]
struct TestPage {
    version: String,
    sapi: String,
    extensions: Vec<String>,
}

fn production_apache_ports(root: &Path) -> Vec<u16> {
    crate::production_endpoints::parse_apache_listen_endpoints(root)
        .iter()
        .map(|e| e.port)
        .collect()
}

/// 8080, unless this install's own Apache listens there (a common setup when
/// something else holds port 80). Then the first free port from 8081 that
/// Apache doesn't use, or 8081 if none is free, so the "in use" message
/// names it. A busy 8080 that isn't production's keeps 8080: it's usually
/// the automatic upgrade's test site, which the message tells the user to stop.
fn choose_test_port(production_ports: &[u16], is_free: &dyn Fn(u16) -> bool) -> u16 {
    if !production_ports.contains(&TEST_PORT) {
        return TEST_PORT;
    }
    (TEST_PORT + 1..=TEST_PORT + 99)
        .find(|p| !production_ports.contains(p) && is_free(*p))
        .unwrap_or(TEST_PORT + 1)
}

fn run_test_server(
    httpd: &Path,
    env: &inventory::ProbeEnv,
    conf: &Path,
    port: u16,
) -> TestServerOutcome {
    let test_dir = env.cwd;
    let url = format!("http://127.0.0.1:{port}/{TEST_PAGE}");
    let failed = |detail: String| TestServerOutcome {
        url: url.clone(),
        ok: false,
        php_version: None,
        sapi: None,
        extensions: Vec::new(),
        detail: Some(detail),
    };
    if let Some(holder) = crate::ports::port_holder(port) {
        return failed(crate::ports::port_in_use_message(port, &holder));
    }
    let mut child = match crate::platform::command(httpd)
        .args([
            "-X",
            "-d",
            &test_dir.to_string_lossy(),
            "-f",
            &conf.to_string_lossy(),
        ])
        .current_dir(test_dir)
        .env("PATH", &env.path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return failed(format!("couldn't start {}: {e}", httpd.display())),
    };
    let result = (|| -> std::result::Result<TestPage, String> {
        crate::apache_smoke::wait_until_port_busy(port, Duration::from_secs(30)).map_err(|_| {
            format!(
                "the test web server didn't start; see {}",
                test_dir.join("logs").join("error.log").display()
            )
        })?;
        let owned = crate::owned_process::OwnedProcess::capture(child.id(), httpd, conf)
            .map_err(|e| e.to_string())?;
        if !owned.owns_port(port) {
            let holder =
                crate::ports::port_holder(port).unwrap_or_else(|| "an unknown listener".into());
            return Err(format!(
                "{}; the listener is not the test web server",
                crate::ports::port_in_use_message(port, &holder)
            ));
        }
        let client = crate::local_http::client_builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| e.to_string())?;
        let mut last = String::new();
        for _ in 0..10 {
            match client.get(&url).send() {
                Ok(resp) => {
                    let status = resp.status();
                    let body = resp.text().unwrap_or_default();
                    match serde_json::from_str::<TestPage>(&body) {
                        Ok(page) if status.is_success() => return Ok(page),
                        _ => {
                            last = format!(
                                "HTTP {status}: {}",
                                body.chars().take(300).collect::<String>()
                            )
                        }
                    }
                }
                Err(e) => last = e.to_string(),
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Err(format!("the test page didn't answer as expected ({last})"))
    })();
    let _ = child.kill();
    let _ = child.wait();
    match result {
        Ok(page) => TestServerOutcome {
            url,
            ok: page.sapi == "apache2handler",
            php_version: Some(page.version),
            detail: (page.sapi != "apache2handler")
                .then(|| format!("PHP ran as {} instead of an Apache module", page.sapi)),
            sapi: Some(page.sapi),
            extensions: page.extensions,
        },
        Err(detail) => failed(crate::failure_logs::append_paths(
            &detail,
            &[
                test_dir.join("logs/error.log"),
                test_dir.join("logs/php_error_log"),
            ],
        )),
    }
}

/// A preparation the test web server never tried: never ready for a real
/// install (L contract), only a warning for a test instance.
fn untested_preparation(test_instance: bool) -> (FindingLevel, &'static str) {
    if test_instance {
        (
            FindingLevel::Warning,
            "The test web server wasn't run, so PHP hasn't been tried under Apache.",
        )
    } else {
        (
            FindingLevel::Blocker,
            "The test web server wasn't run, so PHP hasn't been tried under Apache; prepare again with the test \
             server to switch a real install.",
        )
    }
}

fn findings(
    r: &PhpPrepareReport,
    release: &PhpRelease,
    current: &inventory::PhpCheckReport,
    root: &Path,
    ran_test_server: bool,
) -> Vec<PhpFinding> {
    let mut out = Vec::new();
    let mut add = |level, message: String| out.push(PhpFinding { level, message });
    let target = release.php_version();

    if !r.copied_extensions.is_empty() {
        add(
            FindingLevel::Info,
            format!(
                "Copied from your current PHP, because the official build doesn't include them and PHP {} is \
                 in the same release line: {}. The tests below loaded them with the new PHP.",
                release.version,
                r.copied_extensions.join(", ")
            ),
        );
    }
    if !r.outside_extensions.is_empty() {
        add(
            FindingLevel::Info,
            format!(
                "php.ini loads these from outside the PHP folder, so they stay where they are and are used with \
                 PHP {} too: {}. The tests below loaded them with the new PHP. If one is built for another PHP \
                 release line, it won't load: replace it with a build for PHP {} (thread safe, x64).",
                release.version,
                r.outside_extensions.join(", "),
                release.version
            ),
        );
    }
    if !r.missing_extension_files.is_empty() {
        let message = if r.line_change {
            format!(
                "php.ini turns on extensions the official PHP {} build doesn't include, and your current \
                 copies are built for another release line, so they can't be used: {}. To update: turn them \
                 off in php.ini (put a ; in front of each line), prepare and switch, then download builds \
                 made for PHP {} (thread safe, x64) from the extension's own site, put them in php\\ext and \
                 turn them on again.",
                release.version,
                r.missing_extension_files.join(", "),
                release.version
            )
        } else {
            format!(
                "php.ini turns on extensions that neither the official PHP {} build nor your current php\\ext \
                 folder has: {}. Turn them off in php.ini (put a ; in front of each line), or put the missing \
                 files in php\\ext, then prepare again.",
                release.version,
                r.missing_extension_files.join(", ")
            )
        };
        let message = if r.line_change
            && r.missing_extension_files
                .iter()
                .any(|f| f.to_ascii_lowercase().starts_with("php_xdebug"))
        {
            format!("{message} Or choose Download matching Xdebug and prepare again.")
        } else {
            message
        };
        add(FindingLevel::Blocker, message);
    }
    match (&r.cli, &r.cli_error) {
        (Some(cli), _) => {
            if !cli.startup_messages.is_empty() {
                add(
                    FindingLevel::Blocker,
                    format!(
                        "The new PHP prints messages when it starts with your php.ini: {}",
                        cli.startup_messages.join(" | ")
                    ),
                );
            }
            let matches = PhpVersion::parse(&cli.version)
                .zip(target)
                .is_some_and(|(a, b)| a.same_release(&b));
            if !matches {
                add(
                    FindingLevel::Blocker,
                    format!(
                        "The prepared php.exe reports PHP {}, not {}.",
                        cli.version, release.version
                    ),
                );
            }
        }
        (None, Some(e)) => add(
            FindingLevel::Blocker,
            format!("The new php.exe didn't run: {e}"),
        ),
        (None, None) => {}
    }
    if !r.commented_out_settings.is_empty() {
        add(
            FindingLevel::Warning,
            format!(
                "PHP {} deprecates these php.ini settings, so they're commented out in the new php.ini \
                 (your current one is unchanged): {}.",
                release.version,
                r.commented_out_settings.join(", ")
            ),
        );
    }
    if !r.modules_lost.is_empty() {
        add(
            FindingLevel::Blocker,
            format!(
                "The new PHP doesn't load modules your current PHP has: {}.",
                r.modules_lost.join(", ")
            ),
        );
    }
    if let (Some(have), Some(need)) = (
        r.vc_runtime.as_deref().and_then(parse_file_version),
        r.vc_runtime_needed.as_deref().and_then(parse_file_version),
    ) {
        if have < need {
            add(
                FindingLevel::Warning,
                format!(
                    "This PHP build needs the Microsoft Visual C++ runtime {}.{} or later; this computer has {}.{}. \
                     Install the latest Visual C++ Redistributable (x64) if Apache can't load it.",
                    need.0, need.1, have.0, have.1
                ),
            );
        }
    }
    match &r.apache_config_test {
        Some(t) if !t.ok => add(
            FindingLevel::Blocker,
            format!("Apache can't load the new PHP: {}", t.output),
        ),
        _ => {}
    }
    match &r.test_server {
        Some(t) if t.ok => {
            let web = t.php_version.as_deref().and_then(PhpVersion::parse);
            if !web.zip(target).is_some_and(|(a, b)| a.same_release(&b)) {
                add(
                    FindingLevel::Blocker,
                    format!(
                        "The test web server ran PHP {}, not {}.",
                        t.php_version.as_deref().unwrap_or("?"),
                        release.version
                    ),
                );
            }
        }
        Some(t) => add(
            FindingLevel::Blocker,
            format!(
                "The test web server couldn't run the new PHP: {}",
                t.detail.as_deref().unwrap_or("unknown error")
            ),
        ),
        None if ran_test_server => {}
        None => {
            let (level, message) =
                untested_preparation(crate::php_update::test_instance::load(root).is_some());
            add(level, message.into());
        }
    }

    if !r.apache_extensions_lost.is_empty() {
        add(
            FindingLevel::Blocker,
            format!(
                "Under Apache, the new PHP didn't load {} (your current php.exe does). PHP said: {}",
                r.apache_extensions_lost.join(", "),
                if r.apache_php_startup_messages.is_empty() {
                    "nothing".to_string()
                } else {
                    r.apache_php_startup_messages.join(" | ")
                }
            ),
        );
    } else if !r.apache_php_startup_messages.is_empty() {
        add(
            FindingLevel::Warning,
            format!(
                "Under Apache, the new PHP printed messages when it started: {}",
                r.apache_php_startup_messages.join(" | ")
            ),
        );
    }
    if !r.auto_includes_not_tested.is_empty() {
        add(
            FindingLevel::Warning,
            format!(
                "Your php.ini runs extra code on every page ({}). Preparation turned that off on its test \
                 web server so it couldn't touch your sites or their data, so the new PHP has not run that \
                 code. After the switch it runs as before; check a page that uses it.",
                r.auto_includes_not_tested.join("; ")
            ),
        );
    }
    let preloaded: Vec<String> = r
        .shared_dlls
        .iter()
        .filter(|d| d.preload)
        .map(|d| match (d.in_apache, &d.php_version) {
            (false, _) => format!("{} (not in Apache's folder)", d.name),
            (true, php) => format!(
                "{} (Apache {}, PHP {})",
                d.name,
                d.apache_version.as_deref().unwrap_or("?"),
                php.as_deref().unwrap_or("?")
            ),
        })
        .collect();
    if !preloaded.is_empty() {
        add(
            FindingLevel::Info,
            format!(
                "Apache would otherwise use its own older copy of, or not find, {}. The test loaded PHP's \
                 copies first; the switch adds the same LoadFile lines to httpd-xampp.conf, and putting the \
                 old PHP back removes them.",
                preloaded.join(", ")
            ),
        );
    }

    if r.line_change {
        add(
            FindingLevel::Warning,
            format!(
                "This changes PHP from {} to {}. Themes, plugins and custom code can break on a new release line; \
                 after the switch only page loads are checked, so test forms and plugins yourself.",
                r.current_version.as_deref().unwrap_or("?"),
                release.version
            ),
        );
        let sites = crate::discover::scan_wordpress_sites(&root.join("htdocs"));
        if !sites.is_empty() {
            let names: Vec<String> = sites
                .iter()
                .filter_map(|p| p.strip_prefix(root.join("htdocs")).ok())
                .map(|p| p.display().to_string())
                .collect();
            add(
                FindingLevel::Warning,
                format!(
                    "Check these WordPress sites support PHP {}: {}.",
                    target.map(|t| t.line()).unwrap_or_default(),
                    names.join(", ")
                ),
            );
        }
    }
    // A patch update can still be outside phpMyAdmin's published range.
    if let (Some(pma), Some(t)) = (&current.phpmyadmin_version, target) {
        if let Some(message) = super::phpmyadmin_compat::warning(pma, &t) {
            add(FindingLevel::Warning, message);
        }
    }
    if !r.path_names_php_folder {
        add(
            FindingLevel::Info,
            format!(
                "PATH doesn't include {}, as is normal for XAMPP. Apache finds the DLLs PHP needs in its own \
                 folder or through the LoadFile lines; the test above ran the same way production will.",
                root.join("php").display()
            ),
        );
    }
    if !r.left_behind.is_empty() {
        add(
            FindingLevel::Info,
            format!(
                "Left behind (files of the old PHP build): {}.",
                r.left_behind.join(", ")
            ),
        );
    }
    if !r.carried_over.is_empty() {
        add(
            FindingLevel::Info,
            format!(
                "Copied from XAMPP's php folder: {}.",
                r.carried_over.join(", ")
            ),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn hung_apache_config_probes_time_out_or_cancel() {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};
        for cancel in [false, true] {
            let control = crate::jobs::JobControl::default();
            let flag = control.cancel_flag();
            let request = std::thread::spawn(move || {
                if cancel {
                    std::thread::sleep(Duration::from_millis(500));
                    flag.store(true, Ordering::SeqCst);
                }
            });
            let start = Instant::now();
            let outcome = crate::jobs::with_job(control, || {
                super::apache_config_output(
                    crate::platform::command("powershell.exe").args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "Start-Sleep -Seconds 30",
                    ]),
                    if cancel {
                        Duration::from_secs(30)
                    } else {
                        Duration::from_millis(500)
                    },
                )
            });
            request.join().unwrap();
            assert!(!outcome.ok);
            assert!(
                outcome
                    .output
                    .contains(if cancel { "cancelled" } else { "timed out" }),
                "{}",
                outcome.output
            );
            assert!(start.elapsed() < Duration::from_secs(10));
            assert!(!crate::jobs::cancel_requested());
        }
    }

    #[test]
    fn the_test_web_server_moves_off_8080_only_when_production_apache_uses_it() {
        let all_free = |_: u16| true;
        assert_eq!(super::choose_test_port(&[80, 443], &all_free), 8080);
        assert_eq!(super::choose_test_port(&[8080], &all_free), 8081);
        assert_eq!(super::choose_test_port(&[8080, 8081], &all_free), 8082);
        let busy_8081 = |p: u16| p != 8081;
        assert_eq!(super::choose_test_port(&[8080], &busy_8081), 8082);
        assert_eq!(super::choose_test_port(&[8080], &|_| false), 8081);
        // A busy 8080 that isn't production's stays: the message names it.
        assert_eq!(super::choose_test_port(&[80], &|p| p != 8080), 8080);
    }

    use super::*;

    #[test]
    fn commenting_out_settings_keeps_crlf_line_endings() {
        let ini = "[PHP]\r\nmemory_limit=128M\r\nold_setting=1\r\n";
        let (out, changed) = comment_out_settings(ini, &["old_setting".to_string()], "8.3");
        assert_eq!(changed, ["old_setting"]);
        assert!(
            !out.replace("\r\n", "").contains('\n'),
            "every line ends in CRLF: {out:?}"
        );
        assert!(out.ends_with(";old_setting=1\r\n"), "{out:?}");
        let (lf, _) =
            comment_out_settings("a=1\nold_setting=1", &["old_setting".to_string()], "8.3");
        assert!(
            !lf.contains('\r') && lf.ends_with(";old_setting=1"),
            "{lf:?}"
        );
    }

    #[test]
    fn an_untested_preparation_is_never_ready_for_a_real_install() {
        assert!(matches!(
            untested_preparation(false).0,
            FindingLevel::Blocker
        ));
        assert!(matches!(
            untested_preparation(true).0,
            FindingLevel::Warning
        ));
    }

    #[test]
    fn carries_xampp_extras_and_leaves_old_build_files() {
        let old: Vec<(String, bool)> = [
            ("pear", true),
            ("PEAR.bat", false),
            ("php.ini", false),
            ("icudt71.dll", false),
            ("php8ts.dll", false),
            ("phpunit", true),
            ("ext", true),
            ("tmp", true),
            ("CompatInfo.php", false),
            ("php8embed.lib", false),
        ]
        .iter()
        .map(|(n, d)| (n.to_string(), *d))
        .collect();
        let new: BTreeSet<String> = ["php8ts.dll", "ext", "icudt77.dll"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (carry, leave) = carry_over_plan(&old, &new);
        assert_eq!(
            carry,
            ["CompatInfo.php", "PEAR.bat", "pear", "phpunit", "tmp"]
        );
        assert_eq!(leave, ["icudt71.dll", "php8embed.lib"]);
    }

    #[test]
    fn reads_enabled_extensions_like_php_does() {
        let ini = "[PHP]\n;extension=ldap\nextension=curl\nextension = php_openssl.dll ; comment\n\
                   zend_extension=\"D:\\xampp\\php\\ext\\php_xdebug.dll\"\nextension_dir=\"ext\"\n";
        let enabled = enabled_extensions(ini);
        assert_eq!(
            enabled,
            [
                "curl",
                "php_openssl.dll",
                "D:\\xampp\\php\\ext\\php_xdebug.dll"
            ]
        );
        let files: Vec<_> = enabled.iter().map(|e| extension_file_name(e)).collect();
        assert_eq!(files, ["php_curl.dll", "php_openssl.dll", "php_xdebug.dll"]);
        assert_eq!(extension_file_name("opcache"), "php_opcache.dll");
        assert_eq!(extension_file_name("php_ftp"), "php_ftp.dll");
    }

    #[test]
    fn runtime_logs_and_sessions_are_refreshed_after_stop_without_freezing_packages() {
        let base = std::env::temp_dir().join(format!("xt-runtime-{:016x}", rand::random::<u64>()));
        let php = base.join("php");
        let incoming = base.join("incoming");
        for dir in [
            php.join("logs"),
            php.join("runtime/sessions"),
            php.join("pear"),
            incoming.join("logs"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(php.join("php.ini"), format!("error_log=\"{}/runtime/errors.log\"\nsession.save_path=\"2;0600;{}/runtime/sessions\"\n", php.display(), php.display())).unwrap();
        std::fs::write(php.join("pear/Mail.php"), "package").unwrap();
        std::fs::write(php.join("logs/php_error_log"), "before").unwrap();
        std::fs::write(incoming.join("logs/stale.log"), "stale").unwrap();
        let recorded = capture_carry_over_source(&php).unwrap();
        std::fs::write(
            php.join("logs/php_error_log"),
            "warning from baseline probe",
        )
        .unwrap();
        std::fs::write(php.join("runtime/errors.log"), "custom error").unwrap();
        std::fs::write(php.join("runtime/sessions/sess_1"), "latest session").unwrap();
        assert_eq!(recorded, capture_carry_over_source(&php).unwrap());
        refresh_runtime_files(&php, &incoming).unwrap();
        assert_eq!(
            std::fs::read_to_string(incoming.join("logs/php_error_log")).unwrap(),
            "warning from baseline probe"
        );
        assert_eq!(
            std::fs::read_to_string(incoming.join("runtime/errors.log")).unwrap(),
            "custom error"
        );
        assert_eq!(
            std::fs::read_to_string(incoming.join("runtime/sessions/sess_1")).unwrap(),
            "latest session"
        );
        assert!(!incoming.join("logs/stale.log").exists());
        std::fs::write(php.join("pear/Mail.php"), "changed package").unwrap();
        assert_ne!(recorded, capture_carry_over_source(&php).unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn test_ini_points_every_xampp_path_into_the_test_folders() {
        let production = r#"[PHP]
engine=On
extension_dir = "D:/xampp/php/ext"
upload_tmp_dir = "\xampp\tmp"
error_log="\xampp\php\logs\php_error_log"
zend_extension="D:\xampp\php\ext\php_xdebug.dll"
include_path = ".;\xampp\php\PEAR"
[browscap]
browscap = "\xampp\php\extras\browscap.ini"
[Session]
session.save_path = "\xampp\tmp"
;session.save_path = "/old"
"#;
        let ini = test_ini(
            production,
            Path::new(r"D:\xampp\php"),
            Path::new(r"C:\work\php-staged\php-8.2.35-1"),
            Path::new(r"C:\work\php-test"),
        );
        assert!(
            ini.contains("extension_dir = \"C:/work/php-staged/php-8.2.35-1/ext\""),
            "{ini}"
        );
        assert!(
            ini.contains("session.save_path = \"C:/work/php-test/tmp\""),
            "{ini}"
        );
        assert!(
            ini.contains(r#"zend_extension="C:/work/php-staged/php-8.2.35-1\ext\php_xdebug.dll""#),
            "{ini}"
        );
        assert!(
            ini.contains(r#"browscap = "C:/work/php-staged/php-8.2.35-1\extras\browscap.ini""#),
            "{ini}"
        );
        assert!(
            ini.contains(r#"include_path = ".;C:/work/php-staged/php-8.2.35-1\PEAR""#),
            "{ini}"
        );
        // Nothing active still points at the XAMPP folder.
        for line in ini.lines().filter(|l| !l.trim_start().starts_with(';')) {
            assert!(
                !line.to_ascii_lowercase().contains("xampp"),
                "still points at XAMPP: {line}"
            );
        }
        // The overrides sit in [PHP], before [Session].
        assert!(ini.find("sys_temp_dir").unwrap() < ini.find("[Session]").unwrap());
        assert!(ini.contains("engine=On"));
    }

    #[test]
    fn folder_references_only_match_whole_folders_on_the_same_drive() {
        let forms = dir_reference_forms(Path::new(r"D:\xampp\php"));
        let r = |line: &str| rewrite_dir_references(line, &forms, "NEW");
        assert_eq!(r(r#"a = "\xampp\php\PEAR""#), r#"a = "NEW\PEAR""#);
        assert_eq!(r(r#"a = "d:/XAMPP/php""#), r#"a = "NEW""#);
        assert_eq!(r(r"a = \xampp\phpMyAdmin"), r"a = \xampp\phpMyAdmin");
        assert_eq!(r(r"a = C:\xampp\php\x"), r"a = C:\xampp\php\x");
        assert_eq!(r(r"a = .;\xampp\php;\xampp\php\x"), r"a = .;NEW;NEW\x");
        // Found on a real install: a path that merely contains `/xampp/php`.
        let forms = dir_reference_forms(Path::new(r"D:\xampp"));
        let r = |line: &str| rewrite_dir_references(line, &forms, "NEW");
        let alias = r#"Alias /icons/ "D:/xampp-upgrade/staged/xampp-8.2.12/xampp/apache/icons/""#;
        assert_eq!(r(alias), alias);
        assert_eq!(
            r(r#"Alias /icons/ "D:/xampp/apache/icons/""#),
            r#"Alias /icons/ "NEW/apache/icons/""#
        );
    }

    #[test]
    fn test_path_swaps_the_php_folder_entry() {
        let path =
            std::env::join_paths([r"C:\Windows\system32", r"D:\xampp\php\", r"C:\tools"]).unwrap();
        let (swapped, replaced) =
            test_path_env(&path, Path::new(r"D:\xampp\php"), Path::new(r"C:\work\new"));
        assert!(replaced);
        let entries: Vec<_> = std::env::split_paths(&swapped).collect();
        assert_eq!(entries[1], PathBuf::from(r"C:\work\new"));
        assert_eq!(entries[0], PathBuf::from(r"C:\Windows\system32"));
        let (_, replaced) = test_path_env(
            &std::env::join_paths([r"C:\Windows"]).unwrap(),
            Path::new(r"D:\xampp\php"),
            Path::new(r"C:\work\new"),
        );
        assert!(!replaced);
    }

    /// Xdebug and sqlsrv aren't in the official zip: copied from the old
    /// `ext`; one the new build ships is never replaced, and one neither
    /// has stays missing.
    #[test]
    fn enabled_extensions_missing_from_the_new_build_are_copied_from_the_old_ext() {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-php-extcopy-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let old = root.join("old");
        let new = root.join("new");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("php_xdebug.dll"), b"old xdebug").unwrap();
        std::fs::write(old.join("php_sqlsrv.dll"), b"old sqlsrv").unwrap();
        std::fs::write(old.join("php_curl.dll"), b"old curl").unwrap();
        std::fs::write(new.join("php_curl.dll"), b"new curl").unwrap();
        let enabled: Vec<String> = [
            r"C:\xampp\php\ext\php_xdebug.dll",
            "sqlsrv",
            "curl",
            "redis",
            "sqlsrv",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let copied = super::copy_missing_extensions(&enabled, &old, &new).unwrap();
        assert_eq!(copied, vec!["php_sqlsrv.dll", "php_xdebug.dll"]);
        assert_eq!(
            std::fs::read(new.join("php_xdebug.dll")).unwrap(),
            b"old xdebug"
        );
        assert_eq!(
            std::fs::read(new.join("php_curl.dll")).unwrap(),
            b"new curl"
        );
        assert!(!new.join("php_redis.dll").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A DLL php.ini loads by full path from outside the PHP folder stays
    /// where it is; one by full path inside it, a missing file, or a bare
    /// name is looked for in `ext` as before.
    #[test]
    fn an_extension_loaded_from_outside_the_php_folder_isnt_looked_for_in_ext() {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-php-outside-{:016x}",
            rand::random::<u64>()
        ));
        let php = root.join("xampp").join("php");
        let tools = root.join("tools");
        std::fs::create_dir_all(php.join("ext")).unwrap();
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(tools.join("php_xdebug.dll"), b"x").unwrap();
        std::fs::write(php.join("ext").join("php_redis.dll"), b"x").unwrap();
        let outside = tools.join("php_xdebug.dll");
        assert!(super::loaded_from_outside(&outside.to_string_lossy(), &php));
        assert!(super::loaded_from_outside(
            &outside.to_string_lossy().replace('\\', "/"),
            &php
        ));
        assert!(!super::loaded_from_outside(
            &php.join("ext").join("php_redis.dll").to_string_lossy(),
            &php
        ));
        assert!(!super::loaded_from_outside(
            &tools.join("php_gone.dll").to_string_lossy(),
            &php
        ));
        assert!(!super::loaded_from_outside("xdebug", &php));
        assert!(!super::loaded_from_outside("php_xdebug.dll", &php));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shared_folders_gain_only_missing_files() {
        let root = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-php-fill-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let old = root.join("old");
        let new = root.join("new");
        for dir in [
            old.join("extras").join("mibs"),
            new.join("extras"),
            old.join("ext"),
            new.join("ext"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(old.join("extras").join("browscap.ini"), "old").unwrap();
        std::fs::write(old.join("extras").join("mibs").join("A.txt"), "old").unwrap();
        std::fs::write(old.join("extras").join("shared.txt"), "old").unwrap();
        std::fs::write(new.join("extras").join("shared.txt"), "new").unwrap();
        std::fs::write(old.join("ext").join("php_old_only.dll"), "old").unwrap();
        std::fs::write(old.join("php.ini"), "ini").unwrap();
        std::fs::create_dir_all(old.join("pear")).unwrap();

        let (carried, _) = carry_over(&old, &new).unwrap();
        assert!(new.join("extras").join("browscap.ini").is_file());
        assert!(new.join("extras").join("mibs").join("A.txt").is_file());
        assert_eq!(
            std::fs::read_to_string(new.join("extras").join("shared.txt")).unwrap(),
            "new"
        );
        assert!(
            !new.join("ext").join("php_old_only.dll").exists(),
            "old extension builds are never mixed in"
        );
        assert!(
            !new.join("php.ini").exists(),
            "php.ini is copied separately"
        );
        assert!(new.join("pear").is_dir());
        assert!(
            carried.iter().any(|c| c.starts_with("extras (2 files")),
            "{carried:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_source_extra_cannot_be_skipped_during_preparation() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = std::env::temp_dir().join(format!(
            "xampp-php-extra-lock-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("pear")).unwrap();
        let source = root.join("pear/Package.php");
        std::fs::write(&source, "package bytes").unwrap();
        let expected = capture_carry_over_source(&root).unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&source)
            .unwrap();
        assert!(capture_carry_over_source(&root).is_err());
        drop(locked);
        assert_eq!(capture_carry_over_source(&root).unwrap(), expected);
        assert_eq!(std::fs::read(source).unwrap(), b"package bytes");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn test_ini_never_runs_the_operators_prepend_or_append_files() {
        let production = "[PHP]\n\
auto_prepend_file = \"D:/xampp/htdocs/bootstrap.php\"\n\
auto_append_file=D:\\shared\\footer.php ; site footer\n\
;auto_prepend_file = \"/old.php\"\n";
        let ini = test_ini(
            production,
            Path::new(r"D:\xampp\php"),
            Path::new(r"C:\work\php-staged\php-8.2.35-1"),
            Path::new(r"C:\work\php-test"),
        );
        let active: Vec<&str> = ini
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with(';'))
            .filter(|l| l.to_ascii_lowercase().starts_with("auto_"))
            .collect();
        assert_eq!(
            active,
            ["auto_prepend_file = \"\"", "auto_append_file = \"\""],
            "{ini}"
        );
        assert!(!ini
            .lines()
            .filter(|l| !l.trim_start().starts_with(';'))
            .any(|l| l.contains("bootstrap.php") || l.contains("footer.php")));

        assert_eq!(
            auto_include_settings(production),
            [
                "auto_prepend_file = D:/xampp/htdocs/bootstrap.php",
                r"auto_append_file = D:\shared\footer.php",
            ]
        );
        // Empty, `none` and commented-out values run nothing; the last value wins.
        assert!(auto_include_settings(
            "auto_prepend_file =\nauto_append_file = none\n;auto_append_file=x.php\n"
        )
        .is_empty());
        assert!(
            auto_include_settings("auto_prepend_file = a.php\nauto_prepend_file = \"\"\n")
                .is_empty()
        );
    }

    /// A disposable bootstrap that would write a sentinel outside the test
    /// folder is never run by the prepared PHP under the test php.ini.
    #[test]
    #[ignore = "requires XAMPP_TOOLBOX_TEST_PHP_EXE; runs PHP on synthetic files in a temp folder only, no web server or DB"]
    fn the_test_ini_does_not_run_a_prepend_or_append_file() {
        let php =
            std::env::var_os("XAMPP_TOOLBOX_TEST_PHP_EXE").expect("set XAMPP_TOOLBOX_TEST_PHP_EXE");
        let base = std::env::temp_dir().join(format!("xt-autoprepend-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let test_dir = base.join("php-test");
        std::fs::create_dir_all(&test_dir).unwrap();
        let sentinel = base.join("sentinel.txt");
        let fwd = |p: &Path| p.display().to_string().replace('\\', "/");
        for name in ["prepend.php", "append.php"] {
            std::fs::write(
                base.join(name),
                format!(
                    "<?php file_put_contents('{}', '{name}', FILE_APPEND);",
                    fwd(&sentinel)
                ),
            )
            .unwrap();
        }
        let production = format!(
            "[PHP]\nauto_prepend_file = \"{}\"\nauto_append_file = \"{}\"\n",
            fwd(&base.join("prepend.php")),
            fwd(&base.join("append.php"))
        );
        let ini_path = test_dir.join("php.ini");
        std::fs::write(
            &ini_path,
            test_ini(&production, &base.join("php"), &base.join("new"), &test_dir),
        )
        .unwrap();
        std::fs::write(test_dir.join("page.php"), "<?php echo 'ok';").unwrap();
        let out = std::process::Command::new(php)
            .arg("-c")
            .arg(&ini_path)
            .arg(test_dir.join("page.php"))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok");
        assert!(!sentinel.exists(), "a prepend/append file ran");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn test_ini_without_a_php_section_puts_overrides_first() {
        let ini = test_ini(
            "extension=curl\n",
            Path::new(r"D:\xampp\php"),
            Path::new(r"C:\p"),
            Path::new(r"C:\t"),
        );
        assert!(ini.starts_with("; xampp-toolbox test settings"), "{ini}");
    }

    #[test]
    fn test_apache_config_writes_only_into_the_test_folder() {
        let conf = test_httpd_conf(
            Path::new(r"D:\xampp\apache"),
            Path::new(r"C:\work\php-staged\php-8.2.35-1"),
            Path::new(r"C:\work\php-test"),
            8080,
            &["libssh2.dll".to_string()],
        );
        assert!(conf.contains("Listen 127.0.0.1:8080"));
        let preload = conf
            .find("LoadFile \"C:/work/php-staged/php-8.2.35-1/libssh2.dll\"")
            .unwrap();
        assert!(
            preload < conf.find("php8ts.dll").unwrap(),
            "preloads come before PHP"
        );
        assert!(!conf.contains("Listen 80\n") && !conf.contains("443"));
        for directive in [
            "ServerRoot",
            "ErrorLog",
            "PidFile",
            "DocumentRoot",
            "PHPINIDir",
        ] {
            let line = conf.lines().find(|l| l.starts_with(directive)).unwrap();
            assert!(line.contains("C:/work/php-test"), "{line}");
        }
        assert!(conf.contains(
            "LoadModule php_module \"C:/work/php-staged/php-8.2.35-1/php8apache2_4.dll\""
        ));
        assert!(conf.contains("LoadModule mime_module \"D:/xampp/apache/modules/mod_mime.so\""));
        assert!(!conf.contains("CustomLog"), "no access log is configured");
    }

    #[test]
    fn preloads_when_php_has_the_newer_copy_or_apache_has_none() {
        let v = |a, b, c| Some((a, b, c, 0u16));
        assert!(
            should_preload(true, v(1, 10, 0), v(1, 11, 1), true),
            "libssh2 1.10.0 vs 1.11.1"
        );
        assert!(
            !should_preload(true, v(3, 1, 3), v(3, 0, 22), true),
            "never downgrade Apache's OpenSSL"
        );
        assert!(!should_preload(true, v(71, 1, 0), v(71, 1, 0), true));
        assert!(
            !should_preload(true, None, v(1, 0, 0), true),
            "unversioned DLLs Apache has are left alone"
        );
        assert!(
            should_preload(false, None, None, true),
            "brotlidec.dll: curl needs it, Apache has none"
        );
        assert!(
            !should_preload(false, None, v(1, 0, 0), false),
            "not needed, not loaded"
        );
    }

    fn dll(name: &str) -> SharedDll {
        SharedDll {
            name: name.into(),
            in_apache: false,
            apache_version: None,
            php_version: None,
            needed: true,
            preload: true,
        }
    }

    #[test]
    fn dependencies_come_first() {
        let imports: std::collections::BTreeMap<String, Vec<String>> = [
            ("brotlidec.dll", vec!["brotlicommon.dll"]),
            ("icuin71.dll", vec!["icuuc71.dll"]),
            ("icuio71.dll", vec!["icuuc71.dll", "icuin71.dll"]),
            ("icuuc71.dll", vec!["icudt71.dll"]),
            ("libssh2.dll", vec!["libcrypto-3-x64.dll"]),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.into_iter().map(String::from).collect()))
        .collect();
        let mut dlls: Vec<SharedDll> = [
            "brotlicommon.dll",
            "brotlidec.dll",
            "icudt71.dll",
            "icuin71.dll",
            "icuio71.dll",
            "icuuc71.dll",
            "libssh2.dll",
            "nghttp2.dll",
        ]
        .into_iter()
        .map(dll)
        .collect();
        order_by_dependencies(&mut dlls, &imports);
        let order: Vec<&str> = dlls.iter().map(|d| d.name.as_str()).collect();
        let at = |n: &str| order.iter().position(|o| *o == n).unwrap();
        assert!(at("brotlicommon.dll") < at("brotlidec.dll"), "{order:?}");
        assert!(at("icudt71.dll") < at("icuuc71.dll"), "{order:?}");
        assert!(at("icuuc71.dll") < at("icuin71.dll"), "{order:?}");
        assert!(at("icuin71.dll") < at("icuio71.dll"), "{order:?}");
        assert_eq!(order.len(), 8);
        // libcrypto isn't in the list (Apache's is newer): no constraint.
        assert!(
            at("libssh2.dll") < at("nghttp2.dll"),
            "otherwise name order: {order:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn reads_the_import_table() {
        let me = pe_imports(&std::env::current_exe().unwrap());
        assert!(me.iter().any(|i| i == "kernel32.dll"), "{me:?}");
        let kernel32 = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap())
            .join("System32")
            .join("kernel32.dll");
        assert!(
            pe_imports(&kernel32)
                .iter()
                .any(|i| i.starts_with("api-ms-win-")),
            "kernel32 forwards to API sets"
        );
    }

    #[test]
    fn unreadable_files_have_no_imports() {
        assert!(pe_imports_from(b"").is_empty());
        assert!(pe_imports_from(b"MZ").is_empty());
        assert!(pe_imports_from(&[b'M', b'Z', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]).is_empty());
        let mut fake = vec![0u8; 0x200];
        fake[0..2].copy_from_slice(b"MZ");
        fake[0x3C..0x40].copy_from_slice(&0x1F0u32.to_le_bytes());
        assert!(pe_imports_from(&fake).is_empty(), "PE header past the end");
        assert!(pe_imports(Path::new(r"C:\does\not\exist.dll")).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn reads_a_system_dll_version() {
        let kernel32 = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap())
            .join("System32")
            .join("kernel32.dll");
        let v = file_version(&kernel32).expect("kernel32 has a version");
        assert!(v.0 >= 6, "{v:?}");
    }

    #[test]
    fn deprecated_settings_are_commented_out_in_the_new_ini_only() {
        // As PHP 8.4 reported them for XAMPP 8.2.12's php.ini.
        let messages = vec![
            "Deprecated: PHP Startup: session.sid_length INI setting is deprecated in Unknown on line 0".to_string(),
            "Deprecated: PHP Startup: session.sid_bits_per_character INI setting is deprecated in Unknown on line 0"
                .to_string(),
            "Warning: something else".to_string(),
        ];
        let names = deprecated_settings(&messages);
        assert_eq!(
            names,
            ["session.sid_bits_per_character", "session.sid_length"]
        );
        let ini = "[Session]\nsession.sid_length = 26\n;session.sid_length = 32\nsession.sid_bits_per_character = 5\nsession.name = PHPSESSID\n";
        let (out, changed) = comment_out_settings(ini, &names, "8.4.27-1");
        assert_eq!(
            changed,
            ["session.sid_length", "session.sid_bits_per_character"]
        );
        let active: Vec<&str> = out.lines().filter(|l| !l.starts_with(';')).collect();
        assert_eq!(active, ["[Session]", "session.name = PHPSESSID"]);
        assert!(out.contains("; Deprecated in PHP 8.4.27-1"));
    }

    #[test]
    fn modules_lost_ignores_case() {
        let old = vec!["Core".to_string(), "curl".into(), "imap".into()];
        let new = vec!["core".to_string(), "CURL".into()];
        assert_eq!(modules_lost(&old, &new), ["imap"]);
    }

    #[test]
    fn vc_runtime_rules() {
        assert_eq!(vc_runtime_needed("ts-vs17-x64"), Some((14, 30)));
        assert_eq!(vc_runtime_needed("ts-vs16-x64"), Some((14, 20)));
        assert_eq!(parse_file_version("14.51.36247.0\r\n"), Some((14, 51)));
        assert!(parse_file_version("").is_none());
    }
}
