//! The PHP switch, rollback, recovery and finalize (P4, plan §5.7).
//!
//! The switch installs a prepared build (`prepare`) as the install's `php`
//! folder:
//!
//! 1. copy the prepared build to `<xampp>\php-incoming-<version>` (Apache
//!    still running; same drive, so the renames below are all-or-nothing);
//! 2. record the website's PHP version and which pages load (baseline);
//! 3. stop Apache;
//! 4. rename `php` → `php-previous-<old version>`, then the incoming folder
//!    → `php`;
//! 5. if prepare preloaded DLLs (P3 findings), back up `httpd-xampp.conf`
//!    to the work folder and add the `LoadFile` lines;
//! 6. `httpd -t`, start Apache;
//! 7. check the website reports the new PHP and no page that loaded before
//!    fails now.
//!
//! Each step is written to `php-update-journal.json` in the work folder
//! before the next starts. A failure after step 3 rolls back (by default):
//! the new folder is moved aside to `php-failed-...`, the old one renamed
//! back, the config restored, Apache started. A crash is recovered from the
//! journal. Only one previous PHP is kept (plan Q1): finalize deletes it.
//!
//! A test instance (see `test_instance`) goes through exactly the same
//! steps, with its Apache run as a process instead of the Windows service.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::inventory;
use super::prepare::{copy_tree, load_prepared_marker};
use super::release::{self, PhpRelease};
use super::test_instance::{ApacheControl, InstanceApache, ServiceApache};
use super::PhpVersion;
use crate::error::{MigrateError, Result};

pub const JOURNAL_FILE: &str = "php-update-journal.json";
const BACKUP_DIR: &str = "php-update-backup";
const PREVIOUS_PREFIX: &str = "php-previous-";
const PREPARED_FILE_CHECK: &str = "php8apache2_4.dll";
/// Website PHP is read from the first few health targets, as in the check.
const WEBSITE_PROBES: usize = 4;

/// In order: a later step implies the earlier ones happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchStep {
    Started,
    ApacheStopped,
    OldMovedAside,
    NewInPlace,
    ConfigEdited,
    ApacheStarted,
    /// Done and verified; the previous PHP is kept until finalize.
    Switched,
    RolledBack,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchJournal {
    pub xampp_root: PathBuf,
    pub test_instance: bool,
    pub from_version: String,
    pub to_version: String,
    pub previous_dir: PathBuf,
    pub incoming_dir: PathBuf,
    /// Where a rolled-back new PHP was moved.
    #[serde(default)]
    pub failed_dir: Option<PathBuf>,
    /// Copy of `httpd-xampp.conf` from before the `LoadFile` lines.
    #[serde(default)]
    pub config_backup: Option<PathBuf>,
    #[serde(default)]
    pub preload: Vec<String>,
    pub step: SwitchStep,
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
        crate::safety_io::atomic_write(&journal_path(work_root), &serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    /// Still in progress, or switched but not finalized: no new switch
    /// until it's finalized, rolled back or recovered.
    pub fn is_open(&self) -> bool {
        self.step != SwitchStep::RolledBack
    }
}

pub fn journal_path(work_root: &Path) -> PathBuf {
    work_root.join(JOURNAL_FILE)
}

pub fn load_journal(work_root: &Path) -> Option<SwitchJournal> {
    serde_json::from_slice(&std::fs::read(journal_path(work_root)).ok()?).ok()
}

/// The install's Apache: a test instance's process, or (with the explicit
/// production opt-in and administrator rights) the Windows service.
pub fn apache_control(root: &Path, allow_production_writes: bool) -> Result<Box<dyn ApacheControl>> {
    if let Some(instance) = InstanceApache::for_root(root) {
        return Ok(Box::new(instance));
    }
    if !allow_production_writes {
        return Err(MigrateError::GateBlocked(format!(
            "{} is a real install, not a test instance. Changing its PHP needs \
             XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1 (CLI) or the app's confirmation.",
            root.display()
        )));
    }
    crate::elevation::require_elevated("Updating PHP")?;
    Ok(Box::new(ServiceApache {
        root: root.to_path_buf(),
        name: crate::services::resolve_production_apache_service(root)?,
    }))
}

pub struct SwitchOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    /// A pinned, prepared build.
    pub version: &'a str,
    /// Roll back straight away if anything fails after Apache is stopped
    /// (plan Q5: on by default).
    pub auto_rollback: bool,
    pub allow_production_writes: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SwitchOutcome {
    Switched,
    /// Failed, and the previous PHP is back.
    RolledBack { reason: String },
    /// Failed and not rolled back (auto-rollback off, or the rollback
    /// failed too): run `php rollback`.
    NeedsRollback { reason: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct SwitchReport {
    pub from_version: String,
    pub to_version: String,
    pub apache: String,
    pub outcome: SwitchOutcome,
    pub website_php_before: Option<String>,
    pub website_php_after: Option<String>,
    pub regressions: Vec<String>,
    pub previous_dir: PathBuf,
    pub journal: SwitchJournal,
}

pub fn run_php_switch(opts: SwitchOptions) -> Result<SwitchReport> {
    let root = inventory::resolve_xampp_root(opts.xampp_root)?;
    let work_root = opts.work_root;
    crate::safety_io::separate(&root, work_root)?;
    let release = release::find_pinned(work_root, opts.version).ok_or_else(|| {
        MigrateError::GateBlocked(format!("no pinned PHP build matches {}", opts.version))
    })?;
    let control = apache_control(&root, opts.allow_production_writes)?;

    if let Some(j) = load_journal(work_root).filter(SwitchJournal::is_open) {
        return Err(MigrateError::GateBlocked(format!(
            "a PHP switch from {} to {} is {} ; finalize, roll back or recover it first",
            j.from_version,
            j.to_version,
            if j.step == SwitchStep::Switched { "waiting to be finalized" } else { "unfinished" }
        )));
    }
    if let Some(existing) = previous_dirs(&root)?.first() {
        return Err(MigrateError::GateBlocked(format!(
            "{} is still there from an earlier PHP update; finalize that update first (only one previous PHP is kept)",
            existing.display()
        )));
    }
    let current = inventory::installed_php_version(&root)
        .ok_or_else(|| MigrateError::Other("couldn't read this install's PHP version".into()))?;
    let prepared = check_prepared(work_root, &release, &root, &current)?;
    let target = release
        .php_version()
        .ok_or_else(|| MigrateError::Other(format!("unreadable version {}", release.version)))?;

    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(work_root)?;

    let incoming = root.join(format!("php-incoming-{}", release.version));
    if incoming.exists() {
        std::fs::remove_dir_all(&incoming)?;
    }
    crate::jobs::report_progress("Copying the new PHP next to the current one (Apache keeps running)");
    copy_tree(&prepared.dir, &incoming)?;

    crate::jobs::report_progress("Checking the website before the switch");
    let targets = crate::health::health_targets(&root, work_root);
    let baseline = crate::health::probe_http(&targets);
    let website_php_before = website_php(&targets);
    // Last point to cancel (plan §7): nothing in the install has changed
    // apart from the incoming copy.
    if let Err(e) = crate::jobs::check_cancelled() {
        let _ = std::fs::remove_dir_all(&incoming);
        return Err(e);
    }

    let mut journal = SwitchJournal {
        xampp_root: root.clone(),
        test_instance: InstanceApache::for_root(&root).is_some(),
        from_version: current.to_string(),
        to_version: release.version.clone(),
        previous_dir: root.join(format!("{PREVIOUS_PREFIX}{current}")),
        incoming_dir: incoming.clone(),
        failed_dir: None,
        config_backup: None,
        preload: prepared.marker.preload.clone(),
        step: SwitchStep::Started,
        message: None,
        started_at: Utc::now(),
        updated_at: Utc::now(),
    };
    journal.save(work_root)?;

    let mut website_php_after = None;
    let mut regressions = Vec::new();
    let result = (|| -> Result<()> {
        crate::jobs::report_progress(&format!("Stopping {}", control.describe()));
        control.stop()?;
        journal.set(work_root, SwitchStep::ApacheStopped)?;

        crate::jobs::report_progress("Swapping in the new PHP");
        std::fs::rename(root.join("php"), &journal.previous_dir)?;
        journal.set(work_root, SwitchStep::OldMovedAside)?;
        std::fs::rename(&incoming, root.join("php"))?;
        journal.set(work_root, SwitchStep::NewInPlace)?;

        if !journal.preload.is_empty() {
            let conf = httpd_xampp_conf(&root);
            let backup = work_root.join(BACKUP_DIR).join("httpd-xampp.conf");
            std::fs::create_dir_all(backup.parent().expect("has parent"))?;
            std::fs::copy(&conf, &backup)?;
            journal.config_backup = Some(backup);
            let text = std::fs::read_to_string(&conf)?;
            std::fs::write(&conf, add_preload_lines(&text, &root, &journal.preload)?)?;
            journal.set(work_root, SwitchStep::ConfigEdited)?;
        }

        crate::jobs::report_progress("Checking Apache's configuration");
        control.config_test()?;
        crate::jobs::report_progress(&format!("Starting {}", control.describe()));
        control.start()?;
        journal.set(work_root, SwitchStep::ApacheStarted)?;

        crate::jobs::report_progress("Checking the website runs the new PHP");
        website_php_after = website_php(&targets);
        if let Some(before) = &website_php_before {
            match website_php_after.as_deref().and_then(PhpVersion::parse) {
                Some(after) if after.same_release(&target) => {}
                _ => {
                    return Err(MigrateError::GateBlocked(format!(
                        "the website reported PHP {before} before and {} after, not {}",
                        website_php_after.as_deref().unwrap_or("nothing"),
                        release.version
                    )))
                }
            }
        }
        regressions = http_regressions(&baseline, &crate::health::probe_http(&targets));
        if !regressions.is_empty() {
            return Err(MigrateError::GateBlocked(format!(
                "pages that loaded before the switch fail now: {}",
                regressions.join("; ")
            )));
        }
        Ok(())
    })();

    let outcome = match result {
        Ok(()) => {
            journal.message = None;
            journal.set(work_root, SwitchStep::Switched)?;
            SwitchOutcome::Switched
        }
        Err(e) => {
            let reason = e.to_string();
            journal.message = Some(reason.clone());
            journal.save(work_root)?;
            if opts.auto_rollback {
                match rollback_journal(&mut journal, work_root, control.as_ref()) {
                    Ok(()) => SwitchOutcome::RolledBack { reason },
                    Err(rollback_error) => SwitchOutcome::NeedsRollback {
                        reason: format!("{reason}; then the rollback failed: {rollback_error}"),
                    },
                }
            } else {
                SwitchOutcome::NeedsRollback { reason }
            }
        }
    };
    Ok(SwitchReport {
        from_version: journal.from_version.clone(),
        to_version: journal.to_version.clone(),
        apache: control.describe(),
        outcome,
        website_php_before,
        website_php_after,
        regressions,
        previous_dir: journal.previous_dir.clone(),
        journal,
    })
}

struct Prepared {
    dir: PathBuf,
    marker: super::prepare::PreparedMarker,
}

/// The prepared build must exist, have passed prepare, be for this install,
/// and have been prepared from the PHP the install has now.
fn check_prepared(work_root: &Path, release: &PhpRelease, root: &Path, current: &PhpVersion) -> Result<Prepared> {
    let marker = load_prepared_marker(work_root, release).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "PHP {} hasn't been prepared; run `php prepare {}` first",
            release.version, release.version
        ))
    })?;
    if !marker.ready {
        return Err(MigrateError::GateBlocked(format!(
            "PHP {} didn't pass prepare; see reports\\php-prepare.json",
            release.version
        )));
    }
    if crate::safety_io::normalized(&marker.xampp_root)? != crate::safety_io::normalized(root)? {
        return Err(MigrateError::GateBlocked(format!(
            "PHP {} was prepared for {}, not {}; prepare it for this install",
            release.version,
            marker.xampp_root.display(),
            root.display()
        )));
    }
    if !PhpVersion::parse(&marker.from_version).is_some_and(|v| v.same_release(current)) {
        return Err(MigrateError::GateBlocked(format!(
            "this install's PHP is {current} but PHP {} was prepared from {}; prepare it again",
            release.version, marker.from_version
        )));
    }
    let dir = release::extracted_dir(work_root, release);
    if !dir.join(PREPARED_FILE_CHECK).is_file() || !dir.join("php.ini").is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "the prepared PHP in {} is incomplete; prepare it again",
            dir.display()
        )));
    }
    Ok(Prepared { dir, marker })
}

/// `php-previous-*` folders in the install.
pub fn previous_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(root)?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with(PREVIOUS_PREFIX)
        })
        .map(|e| e.path())
        .collect();
    out.sort();
    Ok(out)
}

/// What the GUI needs to choose its page (plan §4.1): an update that's
/// unfinished or waiting to be finalized, and builds ready to switch to.
#[derive(Debug, Clone, Serialize)]
pub struct PhpUpdateStatus {
    /// `None` when no XAMPP was found; `error` says why.
    pub xampp_root: Option<PathBuf>,
    pub error: Option<String>,
    pub test_instance: bool,
    pub current_version: Option<String>,
    /// Where the current PHP goes on a switch.
    pub previous_dir: Option<PathBuf>,
    pub journal: Option<SwitchJournal>,
    /// Pinned builds that passed prepare for this install and the PHP it
    /// runs now, newest first: these can be switched to without preparing
    /// again.
    pub ready_to_switch: Vec<String>,
}

pub fn update_status(xampp_root: Option<&Path>, work_root: &Path) -> PhpUpdateStatus {
    let journal = load_journal(work_root);
    let mut status = PhpUpdateStatus {
        xampp_root: None,
        error: None,
        test_instance: false,
        current_version: None,
        previous_dir: None,
        journal,
        ready_to_switch: Vec::new(),
    };
    let root = match inventory::resolve_xampp_root(xampp_root) {
        Ok(root) => root,
        Err(e) => {
            status.error = Some(e.to_string());
            return status;
        }
    };
    status.test_instance = InstanceApache::for_root(&root).is_some();
    if let Some(current) = inventory::installed_php_version(&root) {
        status.previous_dir = Some(root.join(format!("{PREVIOUS_PREFIX}{current}")));
        status.ready_to_switch = release::load_pinned(work_root)
            .iter()
            .filter(|r| check_prepared(work_root, r, &root, &current).is_ok())
            .map(|r| r.version.clone())
            .collect();
        status.current_version = Some(current.to_string());
    }
    status.xampp_root = Some(root);
    status
}

/// The app's stand-in for the CLI's `XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES`:
/// the XAMPP folder typed exactly (same comparison as the automatic
/// upgrade's confirmation), asked for every time and never stored.
pub fn confirm_typed_root(typed: &str, root: &Path) -> Result<()> {
    let typed = crate::cutover_wizard::normalize_typed_path(typed);
    if typed.is_empty() || typed != crate::cutover_wizard::normalize_typed_path(&root.to_string_lossy()) {
        return Err(MigrateError::GateBlocked(format!(
            "the typed folder doesn't match the XAMPP folder ({})",
            root.display()
        )));
    }
    Ok(())
}

fn httpd_xampp_conf(root: &Path) -> PathBuf {
    root.join("apache").join("conf").join("extra").join("httpd-xampp.conf")
}

fn website_php(targets: &[crate::health::HttpProbeTarget]) -> Option<String> {
    let first: Vec<_> = targets.iter().take(WEBSITE_PROBES).cloned().collect();
    inventory::agreed_website_php(&inventory::probe_website(&first))
}

/// Adds `LoadFile "<root>/php/<dll>"` lines before the active
/// `LoadFile ".../php8ts.dll"`, skipping any already there.
pub(crate) fn add_preload_lines(text: &str, root: &Path, preload: &[String]) -> Result<String> {
    let root_fwd = root.display().to_string().replace('\\', "/");
    let is_active_loadfile = |line: &str| line.trim_start().to_ascii_lowercase().starts_with("loadfile");
    let present = |dll: &str| {
        let needle = format!("/php/{}", dll.to_ascii_lowercase());
        text.lines()
            .any(|l| is_active_loadfile(l) && l.replace('\\', "/").to_ascii_lowercase().contains(&needle))
    };
    let missing: Vec<&String> = preload.iter().filter(|d| !present(d)).collect();
    let mut out = String::new();
    let mut inserted = missing.is_empty();
    for line in text.lines() {
        if !inserted && is_active_loadfile(line) && line.to_ascii_lowercase().contains("php8ts.dll") {
            out.push_str("# Added by xampp-migrate's PHP update: PHP's newer copies of DLLs Apache also ships.\n");
            for dll in &missing {
                out.push_str(&format!("LoadFile \"{root_fwd}/php/{dll}\"\n"));
            }
            inserted = true;
        }
        out.push_str(line);
        out.push('\n');
    }
    if !inserted {
        return Err(MigrateError::GateBlocked(
            "httpd-xampp.conf has no LoadFile line for php8ts.dll to add the new lines before".into(),
        ));
    }
    Ok(out)
}

/// Pages that answered before (any status below 500) but now don't, or
/// return a server error.
pub(crate) fn http_regressions(before: &[crate::health::HttpProbe], after: &[crate::health::HttpProbe]) -> Vec<String> {
    before
        .iter()
        .zip(after)
        .filter(|(b, _)| b.status.is_some_and(|s| s < 500))
        .filter(|(_, a)| a.status.is_none_or(|s| s >= 500))
        .map(|(b, a)| {
            format!(
                "{}{} was {} and is now {}",
                b.url,
                b.host_header.as_deref().map(|h| format!(" (Host: {h})")).unwrap_or_default(),
                b.status.map(|s| s.to_string()).unwrap_or_default(),
                a.status
                    .map(|s| format!("HTTP {s}"))
                    .or_else(|| a.error.clone())
                    .unwrap_or_else(|| "no response".into())
            )
        })
        .collect()
}

/// Puts the previous PHP back, whatever step the journal reached.
fn rollback_journal(journal: &mut SwitchJournal, work_root: &Path, control: &dyn ApacheControl) -> Result<()> {
    let root = journal.xampp_root.clone();
    crate::jobs::report_progress("Rolling back: stopping Apache");
    // Not running is fine: it may have failed to start.
    let _ = control.stop();
    let php = root.join("php");
    if journal.step >= SwitchStep::NewInPlace && php.exists() && journal.previous_dir.exists() {
        let failed = root.join(format!(
            "php-failed-{}-{}",
            journal.to_version,
            Utc::now().format("%Y%m%d-%H%M%S")
        ));
        std::fs::rename(&php, &failed)?;
        journal.failed_dir = Some(failed);
        journal.save(work_root)?;
    }
    if !php.exists() && journal.previous_dir.exists() {
        std::fs::rename(&journal.previous_dir, &php)?;
    }
    if let Some(backup) = &journal.config_backup {
        if backup.is_file() {
            std::fs::copy(backup, httpd_xampp_conf(&root))?;
        }
    }
    if journal.incoming_dir.exists() {
        let _ = std::fs::remove_dir_all(&journal.incoming_dir);
    }
    if !php.join("php.exe").is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "after rolling back, {} has no php.exe; put the previous PHP back by hand",
            php.display()
        )));
    }
    crate::jobs::report_progress("Rolling back: starting Apache");
    control.start()?;
    journal.set(work_root, SwitchStep::RolledBack)
}

/// `php rollback`: put the previous PHP back after a switch (finished or
/// not). Also how an interrupted switch is recovered.
pub fn rollback(xampp_root: Option<&Path>, work_root: &Path, allow_production_writes: bool) -> Result<SwitchJournal> {
    let root = inventory::resolve_xampp_root(xampp_root)?;
    let mut journal = load_journal(work_root)
        .filter(SwitchJournal::is_open)
        .ok_or_else(|| MigrateError::GateBlocked("there's no PHP switch to roll back".into()))?;
    if crate::safety_io::normalized(&journal.xampp_root)? != crate::safety_io::normalized(&root)? {
        return Err(MigrateError::GateBlocked(format!(
            "the PHP switch in progress is for {}, not {}",
            journal.xampp_root.display(),
            root.display()
        )));
    }
    let control = apache_control(&root, allow_production_writes)?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(work_root)?;
    rollback_journal(&mut journal, work_root, control.as_ref())?;
    Ok(journal)
}

#[derive(Debug, Clone, Serialize)]
pub struct FinalizeReport {
    pub deleted: Vec<PathBuf>,
    pub kept: Vec<PathBuf>,
    pub journal_archived_to: PathBuf,
}

/// Ends an update (switched or rolled back): archives the journal to
/// `reports\` and, with `delete_old`, deletes the previous PHP (after a
/// switch) or the failed one (after a rollback). Until then rollback works.
pub fn finalize(xampp_root: Option<&Path>, work_root: &Path, delete_old: bool) -> Result<FinalizeReport> {
    let root = inventory::resolve_xampp_root(xampp_root)?;
    let journal = load_journal(work_root)
        .ok_or_else(|| MigrateError::GateBlocked("there's no PHP update to finalize".into()))?;
    if !matches!(journal.step, SwitchStep::Switched | SwitchStep::RolledBack) {
        return Err(MigrateError::GateBlocked(
            "the PHP switch didn't finish; roll it back (`php rollback`) before finalizing".into(),
        ));
    }
    let _work = crate::safety_io::operation_lock(work_root)?;
    let old = match journal.step {
        SwitchStep::Switched => Some(journal.previous_dir.clone()),
        _ => journal.failed_dir.clone(),
    };
    let mut deleted = Vec::new();
    let mut kept = Vec::new();
    if let Some(dir) = old.filter(|d| d.exists()) {
        let inside = dir.parent().is_some_and(|p| {
            crate::safety_io::normalized(p).ok() == crate::safety_io::normalized(&root).ok()
        });
        let name = dir.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let ours = name.starts_with(PREVIOUS_PREFIX) || name.starts_with("php-failed-");
        if delete_old && inside && ours {
            std::fs::remove_dir_all(&dir)?;
            deleted.push(dir);
        } else {
            kept.push(dir);
        }
    }
    let reports = work_root.join("reports");
    std::fs::create_dir_all(&reports)?;
    let archived = reports.join(format!("php-update-journal-{}.json", Utc::now().format("%Y%m%d-%H%M%S")));
    std::fs::rename(journal_path(work_root), &archived)?;
    let _ = std::fs::remove_dir_all(work_root.join(BACKUP_DIR));
    Ok(FinalizeReport {
        deleted,
        kept,
        journal_archived_to: archived,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const XAMPP_CONF: &str = "LoadFile \"D:/xampp/php/php8ts.dll\"\nLoadFile \"D:/xampp/php/libpq.dll\"\n\
                              LoadModule php_module \"D:/xampp/php/php8apache2_4.dll\"\n";

    #[test]
    fn preload_lines_go_before_php8ts_once() {
        let root = Path::new(r"D:\xampp");
        let preload = vec!["libssh2.dll".to_string(), "nghttp2.dll".to_string()];
        let once = add_preload_lines(XAMPP_CONF, root, &preload).unwrap();
        let lines: Vec<&str> = once.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(
            &lines[..3],
            [
                "LoadFile \"D:/xampp/php/libssh2.dll\"",
                "LoadFile \"D:/xampp/php/nghttp2.dll\"",
                "LoadFile \"D:/xampp/php/php8ts.dll\""
            ]
        );
        let twice = add_preload_lines(&once, root, &preload).unwrap();
        assert_eq!(once, twice, "running it again adds nothing");
        assert!(add_preload_lines("# LoadFile \"D:/xampp/php/php8ts.dll\"\n", root, &preload).is_err());
    }

    fn probe(url: &str, status: Option<u16>) -> crate::health::HttpProbe {
        crate::health::HttpProbe {
            url: url.into(),
            host_header: None,
            status,
            error: status.is_none().then(|| "connection refused".to_string()),
            required_body_contains: None,
            body_contains_match: None,
        }
    }

    #[test]
    fn regressions_are_pages_that_stopped_working() {
        let before = vec![probe("/a", Some(200)), probe("/b", Some(302)), probe("/c", Some(500)), probe("/d", None)];
        let after = vec![probe("/a", Some(500)), probe("/b", Some(302)), probe("/c", None), probe("/d", None)];
        let r = http_regressions(&before, &after);
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].starts_with("/a was 200 and is now HTTP 500"), "{r:?}");
    }

    #[test]
    fn typed_root_must_match_exactly_apart_from_case_quotes_and_slashes() {
        let root = Path::new(r"D:\xampp");
        assert!(confirm_typed_root(r"D:\xampp", root).is_ok());
        assert!(confirm_typed_root(r#" "d:/XAMPP/" "#, root).is_ok());
        assert!(confirm_typed_root("", root).is_err());
        assert!(confirm_typed_root(r"D:\xampp2", root).is_err());
        assert!(confirm_typed_root(r"D:\", root).is_err());
    }

    #[test]
    fn status_without_xampp_says_why() {
        let work = std::env::temp_dir().join(format!(
            "xampp-migrate-test-php-status-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let status = update_status(Some(&work.join("missing")), &work);
        assert!(status.xampp_root.is_none());
        assert!(status.error.is_some());
        assert!(status.journal.is_none());
        assert!(status.ready_to_switch.is_empty());
    }

    #[test]
    fn steps_are_ordered() {
        assert!(SwitchStep::Started < SwitchStep::NewInPlace);
        assert!(SwitchStep::ConfigEdited > SwitchStep::NewInPlace);
        assert!(SwitchStep::Switched > SwitchStep::ApacheStarted);
    }
}
