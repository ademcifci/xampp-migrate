//! The PHP switch, rollback, recovery and finalize (P4, plan §5.7).
//!
//! The switch installs a prepared build (`prepare`) as the install's `php`
//! folder:
//!
//! 1. copy the prepared build to `<xampp>\php-incoming-<version>` (Apache
//!    still running; same drive, so the renames below are all-or-nothing);
//! 2. record the website's PHP version and which pages load (baseline);
//! 3. stop Apache;
//! 4. rename `php` → an unused `php-previous-<old version>[-N]`, then the incoming folder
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
//! journal. Older PHP folders coexist; the journal names this update's exact
//! backup. Finalize keeps it unless deletion is explicitly requested.
//!
//! A test instance (see `test_instance`) goes through exactly the same
//! steps, with its Apache run as a process instead of the Windows service.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::inventory;
use super::prepare::{copy_tree, load_prepared_marker};
use super::release::{self, PhpRelease};
use super::test_instance::{ApacheControl, InstanceApache, ServiceApache};
use super::PhpVersion;
use crate::error::{MigrateError, Result};

pub const JOURNAL_FILE: &str = "php-update-journal.json";
const BACKUP_DIR: &str = "php-update-backup";
const PREVIOUS_PREFIX: &str = "php-previous-";
const RENAME_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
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
    /// Both sides of this switch belong to the installed versions collection.
    #[serde(default)]
    pub kept: bool,
    pub test_instance: bool,
    pub from_version: String,
    pub to_version: String,
    /// Binary identities allow recovery after a restore whose journal write failed.
    #[serde(default)]
    pub from_php_exe_sha256: Option<String>,
    #[serde(default)]
    pub to_php_exe_sha256: Option<String>,
    pub previous_dir: PathBuf,
    /// Finalize-with-Keep records its destination before moving the old PHP.
    #[serde(default)]
    pub retained_dir: Option<PathBuf>,
    pub incoming_dir: PathBuf,
    /// Where a rolled-back new PHP was moved.
    #[serde(default)]
    pub failed_dir: Option<PathBuf>,
    /// Copy of `httpd-xampp.conf` from before the `LoadFile` lines.
    #[serde(default)]
    pub config_backup: Option<PathBuf>,
    /// SHA-256 of the `httpd-xampp.conf` the switch writes. A rollback that
    /// finds anything else there keeps those later edits and puts back only
    /// the updater's preload lines.
    #[serde(default)]
    pub config_after_sha256: Option<String>,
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
        crate::component_swap::save_journal(&journal_path(work_root), self)?;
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

/// Missing is `None`; present but unreadable is an error, never "no update".
pub fn load_journal(work_root: &Path) -> Result<Option<SwitchJournal>> {
    match std::fs::read(journal_path(work_root)) {
        Ok(bytes) => {
            let journal: SwitchJournal = serde_json::from_slice(&bytes).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "the PHP recovery journal ({JOURNAL_FILE}) is unreadable; preserve it and restore a readable copy \
                 before rolling back, finalizing or starting another PHP update"
            ))
            })?;
            if journal.kept {
                for (actual, version) in [
                    (&journal.previous_dir, &journal.from_version),
                    (&journal.incoming_dir, &journal.to_version),
                ] {
                    let expected = super::kept::version_path(&journal.xampp_root, version)?;
                    if crate::safety_io::normalized(actual)?
                        != crate::safety_io::normalized(&expected)?
                    {
                        return Err(MigrateError::GateBlocked("the kept PHP journal names a folder outside its version collection; preserve it and restore the recorded paths before recovery".into()));
                    }
                }
                if let Some(failed) = &journal.failed_dir {
                    if crate::safety_io::normalized(failed)?
                        != crate::safety_io::normalized(&journal.incoming_dir)?
                    {
                        return Err(MigrateError::GateBlocked(
                            "the kept PHP rollback destination does not match its version".into(),
                        ));
                    }
                }
            }
            Ok(Some(journal))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The install's Apache: a test instance's process, or (with the explicit
/// production opt-in and administrator rights) the Windows service.
pub fn apache_control(
    root: &Path,
    allow_production_writes: bool,
) -> Result<Box<dyn ApacheControl>> {
    apache_control_for(root, allow_production_writes, "Changing its PHP")
}

/// [`apache_control`] for another change to the install (Local HTTPS, Local
/// domains): `action` ("Setting up Local HTTPS") names it in the refusals,
/// which would otherwise talk about PHP.
pub fn apache_control_for(
    root: &Path,
    allow_production_writes: bool,
    action: &str,
) -> Result<Box<dyn ApacheControl>> {
    apache_control_checked(root, None, allow_production_writes, action)
}

/// `apache_control` for the PHP switch and rollback: `typed_root` is the
/// install folder typed again by the person, and a real install needs it to
/// match, whichever caller (app or CLI) asked.
fn apache_control_confirmed(
    root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
) -> Result<Box<dyn ApacheControl>> {
    apache_control_checked(
        root,
        Some(typed_root),
        allow_production_writes,
        "Changing its PHP",
    )
}

fn apache_control_checked(
    root: &Path,
    typed_root: Option<&str>,
    allow_production_writes: bool,
    action: &str,
) -> Result<Box<dyn ApacheControl>> {
    if let Some(instance) = InstanceApache::for_root(root) {
        super::test_instance::require_genuine(root)?;
        return Ok(Box::new(instance));
    }
    if !allow_production_writes {
        return Err(MigrateError::GateBlocked(format!(
            "{} is a real install, not a test instance. {action} needs production-write \
             authorization (CLI: --approve with --confirm-root and \
             XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1, cutover wizard authorization, or typing the \
             production folder in the app, elevated).",
            root.display()
        )));
    }
    if let Some(typed) = typed_root {
        confirm_typed_root(typed, root)?;
    }
    crate::elevation::require_elevated(if action == "Changing its PHP" {
        "Updating PHP"
    } else {
        action
    })?;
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
    /// The install folder typed again to confirm (checked for a real install).
    pub typed_root: &'a str,
    pub allow_production_writes: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SwitchOutcome {
    Switched,
    /// Failed, and the previous PHP is back.
    RolledBack {
        reason: String,
    },
    /// Failed and not rolled back (auto-rollback off, or the rollback
    /// failed too): run `php rollback`.
    NeedsRollback {
        reason: String,
    },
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
    /// The website reported its PHP version before the switch, so the new
    /// one was checked against it. False: the version wasn't verified.
    #[serde(default)]
    pub website_version_checked: bool,
    /// Pages that loaded before the switch and were compared after it.
    /// Zero: no page comparison was possible.
    #[serde(default)]
    pub pages_compared: usize,
}

pub fn run_php_switch(opts: SwitchOptions) -> Result<SwitchReport> {
    run_switch(opts, false)
}

pub fn run_kept_php_switch(opts: SwitchOptions) -> Result<SwitchReport> {
    run_switch(opts, true)
}

fn run_switch(opts: SwitchOptions, kept: bool) -> Result<SwitchReport> {
    let root = std::path::absolute(inventory::resolve_xampp_root(opts.xampp_root)?)?;
    let work_root = opts.work_root;
    crate::safety_io::separate(&root, work_root)?;
    crate::safety_io::require_supported_paths(&root, work_root)?;
    let control = apache_control_confirmed(&root, opts.typed_root, opts.allow_production_writes)?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(work_root)?;
    crate::component_swap::ensure_no_other_update(
        work_root,
        crate::component_swap::Component::Php,
    )?;
    crate::component_swap::ensure_no_full_upgrade_open(work_root)?;
    crate::install_registry::claim(&root, work_root, crate::install_registry::Scope::Upgrade)?;
    if let Some(j) = load_journal(work_root)?.filter(SwitchJournal::is_open) {
        return Err(MigrateError::GateBlocked(format!(
            "a PHP switch from {} to {} is {} ; finalize, roll back or recover it first",
            j.from_version,
            j.to_version,
            if j.step == SwitchStep::Switched {
                "waiting to be finalized"
            } else {
                "unfinished"
            }
        )));
    }
    let current = inventory::installed_php_version(&root)
        .ok_or_else(|| MigrateError::Other("couldn't read this install's PHP version".into()))?;
    let (prepared, target) = if kept {
        let target = super::kept::parse_version(opts.version)?;
        if let Some(ended) = release::version_end_of_life_label(
            opts.version,
            work_root,
            chrono::Local::now().date_naive(),
        ) {
            crate::jobs::report_progress(&format!(
                "Warning: kept PHP {} gets no security fixes ({ended})",
                opts.version
            ));
        }
        if target.same_release(&current) {
            return Err(MigrateError::GateBlocked(
                "that PHP version is already active".into(),
            ));
        }
        super::kept::require_unused(&root, &current.to_string())?;
        (
            super::kept::check_target(&root, work_root, &target)?,
            target,
        )
    } else {
        let release = release::find_pinned(work_root, opts.version).ok_or_else(|| {
            MigrateError::GateBlocked(format!("no pinned PHP build matches {}", opts.version))
        })?;
        if release::version_end_of_life_label(
            &release.version,
            work_root,
            chrono::Local::now().date_naive(),
        )
        .is_some()
        {
            return Err(MigrateError::GateBlocked("normal PHP updates cannot target a line that no longer gets security fixes; use kept versions instead".into()));
        }
        let prepared = check_prepared(work_root, &release, &root, &current)?;
        let target = release.php_version().ok_or_else(|| {
            MigrateError::Other(format!("unreadable version {}", release.version))
        })?;
        (prepared, target)
    };

    check_before_incoming_copy(&root, &prepared.dir, control.as_ref())?;

    let incoming = if kept {
        prepared.dir.clone()
    } else {
        root.join(format!("php-incoming-{target}"))
    };
    if !kept && incoming.exists() {
        std::fs::remove_dir_all(&incoming)?;
    }
    // Until the journal is saved, the incoming copy is the only change to
    // the install; any failure up to there removes it again.
    let before_stop = (|| -> Result<_> {
        crate::jobs::report_progress(if kept {
            "Checking the installed PHP before switching (Apache keeps running)"
        } else {
            "Copying the new PHP next to the current one (Apache keeps running)"
        });
        if !kept {
            copy_tree(&prepared.dir, &incoming)?;
        }
        prepared.marker.verify_files(&incoming)?;

        crate::jobs::report_progress("Checking the website before the switch");
        let targets = crate::health::health_targets(&root, work_root)?;
        let baseline = crate::health::probe_http(&targets);
        let website_php_before = website_php(&targets);
        // Last point to cancel (plan §7): nothing in the install has changed
        // apart from the incoming copy.
        crate::jobs::check_cancelled()?;
        prepared.marker.verify_source(&root)?;

        inventory::require_production_paths(&root)?;

        let mut journal = SwitchJournal {
            xampp_root: root.clone(),
            kept,
            test_instance: InstanceApache::for_root(&root).is_some(),
            from_version: current.to_string(),
            to_version: target.to_string(),
            from_php_exe_sha256: Some(crate::hash::sha256_file(&root.join("php/php.exe"))?),
            to_php_exe_sha256: Some(crate::hash::sha256_file(&incoming.join("php.exe"))?),
            previous_dir: if kept {
                super::kept::require_unused(&root, &current.to_string())?
            } else {
                next_previous_dir(&root, &current)?
            },
            retained_dir: None,
            incoming_dir: incoming.clone(),
            failed_dir: None,
            config_backup: None,
            config_after_sha256: config_backup_needed(&prepared)
                .then(|| crate::hash::sha256_bytes(prepared.apache_config.after.as_bytes())),
            preload: prepared.marker.preload.clone(),
            step: SwitchStep::Started,
            message: None,
            started_at: Utc::now(),
            updated_at: Utc::now(),
        };
        // A rolled-back switch that wasn't finalized: keep its record (and where
        // its failed copy is) instead of overwriting it.
        crate::component_swap::archive_history(work_root, &journal_path(work_root))?;
        // Persist the backup reference before any live mutation.
        if config_backup_needed(&prepared) {
            backup_config(&mut journal, work_root)?;
        }
        journal.save(work_root)?;
        Ok((journal, targets, baseline, website_php_before))
    })();
    let (mut journal, targets, baseline, website_php_before) = match before_stop {
        Ok(ready) => ready,
        Err(e) => {
            // Nothing else changed; a copy that can't be removed is said so,
            // not hidden behind "your XAMPP wasn't changed".
            if let Err(cleanup) = if kept {
                Ok(())
            } else {
                std::fs::remove_dir_all(&incoming)
            } {
                if incoming.exists() {
                    return Err(MigrateError::GateBlocked(format!(
                        "{e}. PHP wasn't switched, but the partial copy {} couldn't be removed ({cleanup}); nothing \
                         uses it, delete it by hand",
                        incoming.display()
                    )));
                }
            }
            return Err(e);
        }
    };

    crate::jobs::report_progress(&format!(
        "Retaining the current PHP in {}",
        journal.previous_dir.display()
    ));
    let mut website_php_after = None;
    let mut regressions = Vec::new();
    // Past the last cancellation point: from the stop on, the switch runs to
    // the end or rolls back.
    // Guarded: a panic after the stop becomes an error, so the rollback below runs.
    let result = crate::jobs::uncancellable_guarded(|| -> Result<()> {
        crate::jobs::report_progress(&format!("Stopping {}", control.describe()));
        control.stop()?;
        journal.set(work_root, SwitchStep::ApacheStopped)?;
        // A package/log may have changed while the incoming copy was built
        // or Apache was stopping. Refuse before moving the live PHP tree.
        prepared.marker.verify_source(&root)?;

        if !kept {
            super::prepare::refresh_runtime_files(&root.join("php"), &incoming)?;
        } else {
            prepared.marker.verify_files(&incoming)?;
        }
        if kept {
            std::fs::create_dir_all(root.join(super::kept::DIRECTORY))?;
        }
        crate::jobs::report_progress("Swapping in the new PHP");
        crate::component_swap::rename_with_retry(
            &root.join("php"),
            &journal.previous_dir,
            RENAME_TIMEOUT,
        )?;
        journal.set(work_root, SwitchStep::OldMovedAside)?;
        crate::component_swap::rename_with_retry(&incoming, &root.join("php"), RENAME_TIMEOUT)?;
        journal.set(work_root, SwitchStep::NewInPlace)?;

        if prepared.apache_config.before != prepared.apache_config.after {
            let conf = httpd_xampp_conf(&root);
            crate::safety_io::atomic_write(&conf, prepared.apache_config.after.as_bytes())?;
            journal.set(work_root, SwitchStep::ConfigEdited)?;
        }

        crate::jobs::report_progress("Checking Apache's configuration");
        control.config_test()?;
        crate::jobs::report_progress(&format!("Starting {}", control.describe()));
        control.start()?;
        journal.set(work_root, SwitchStep::ApacheStarted)?;

        crate::jobs::report_progress("Checking the website runs the new PHP");
        passes_within(POST_START_ATTEMPTS, POST_START_DELAY, || {
            website_php_after = website_php(&targets);
            if let Some(before) = &website_php_before {
                match website_php_after.as_deref().and_then(PhpVersion::parse) {
                    Some(after) if after.same_release(&target) => {}
                    _ => {
                        return Err(MigrateError::GateBlocked(format!(
                            "the website reported PHP {before} before and {} after, not {}",
                            website_php_after.as_deref().unwrap_or("nothing"),
                            target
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
        })
    });

    let outcome = match result {
        Ok(()) => {
            journal.message = None;
            // The switch worked: a journal write failing now must not turn
            // it into an error with no report.
            let mut saved = false;
            for _ in 0..3 {
                if journal.set(work_root, SwitchStep::Switched).is_ok() {
                    saved = true;
                    break;
                }
            }
            if !saved {
                journal.message = Some(
                    "The switch succeeded but the journal couldn't be updated; run php status before changing anything else."
                        .to_string(),
                );
                let _ = journal.save(work_root);
            }
            SwitchOutcome::Switched
        }
        Err(e) => {
            let reason = if !matches!(e, MigrateError::Cancelled)
                && journal.step >= SwitchStep::NewInPlace
            {
                crate::failure_logs::append(
                    &e.to_string(),
                    &root,
                    &[
                        crate::failure_logs::Server::Apache,
                        crate::failure_logs::Server::Php,
                    ],
                )
            } else {
                crate::diagnostics::sanitize(&e.to_string())
            };
            journal.message = Some(reason.clone());
            let _ = journal.save(work_root);
            if opts.auto_rollback || journal.step <= SwitchStep::OldMovedAside {
                match rollback_journal(&mut journal, work_root, control.as_ref()) {
                    Ok(()) => SwitchOutcome::RolledBack { reason },
                    Err(rollback_error) => SwitchOutcome::NeedsRollback {
                        reason: format!(
                            "{reason}; then the rollback failed: {rollback_error}. {}",
                            apache_state_phrase(control.as_ref())
                        ),
                    },
                }
            } else {
                // Not rolled back on purpose: say whether the sites are down.
                SwitchOutcome::NeedsRollback {
                    reason: format!("{reason}. {}", apache_state_phrase(control.as_ref())),
                }
            }
        }
    };
    Ok(SwitchReport {
        from_version: journal.from_version.clone(),
        to_version: journal.to_version.clone(),
        apache: control.describe(),
        outcome,
        website_version_checked: website_php_before.is_some(),
        pages_compared: crate::health::passing_probe_count(&baseline),
        website_php_before,
        website_php_after,
        regressions,
        previous_dir: journal.previous_dir.clone(),
        journal,
    })
}

fn check_before_incoming_copy(
    root: &Path,
    prepared: &Path,
    control: &dyn ApacheControl,
) -> Result<()> {
    control.config_test().map_err(|e| MigrateError::GateBlocked(format!("the current Apache configuration failed its check ({e}); nothing was stopped or copied")))?;
    inventory::require_production_paths(root)?;
    if !super::test_instance::is_test_instance(root) {
        crate::services::require_apache_running(root)?;
    }
    if let Some(problem) = inventory::php_folder_link_blocker(root) {
        return Err(MigrateError::GateBlocked(format!(
            "{problem}; nothing was stopped or copied"
        )));
    }
    if let Some(reason) = crate::services::component_program_block_reason(&root.join("php"), &[]) {
        return Err(MigrateError::GateBlocked(format!(
            "{reason}; nothing was stopped or copied"
        )));
    }
    let needed = crate::disk::checked_dir_size(prepared)?.saturating_add(256 << 20);
    crate::disk::require_free_space(root, needed, "the incoming PHP copy")
}

pub(crate) struct Prepared {
    pub(crate) dir: PathBuf,
    pub(crate) marker: super::prepare::PreparedMarker,
    pub(crate) apache_config: super::preload::Plan,
}

/// The prepared build must exist, have passed prepare, be for this install,
/// and have been prepared from the PHP the install has now.
pub(crate) fn check_prepared(
    work_root: &Path,
    release: &PhpRelease,
    root: &Path,
    current: &PhpVersion,
) -> Result<Prepared> {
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
    if marker.version != release.version {
        return Err(MigrateError::GateBlocked(
            "prepared PHP version does not match the release; prepare it again".into(),
        ));
    }
    marker.verify_source(root)?;
    marker.verify_files(&dir)?;
    if !dir.join(PREPARED_FILE_CHECK).is_file() || !dir.join("php.ini").is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "the prepared PHP in {} is incomplete; prepare it again",
            dir.display()
        )));
    }
    let apache_config = super::preload::plan(root, &dir, &marker.preload)?;
    if marker.apache_config_sha256.as_deref()
        != Some(crate::hash::sha256_bytes(apache_config.after.as_bytes()).as_str())
    {
        return Err(MigrateError::GateBlocked("PHP preparation predates DLL preload reconciliation or its Apache plan changed; prepare it again".into()));
    }
    Ok(Prepared {
        dir,
        marker,
        apache_config,
    })
}

/// `php-previous-*` folders in the install.
pub fn previous_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    crate::component_swap::previous_dirs(root, PREVIOUS_PREFIX)
}

/// Pick a free sibling without touching any retained PHP directory or file.
/// Status is a preview; the switch chooses again while holding its root lock.
fn next_previous_dir(root: &Path, current: &PhpVersion) -> Result<PathBuf> {
    for number in 1..=10_000 {
        let suffix = if number == 1 {
            String::new()
        } else {
            format!("-{number}")
        };
        let candidate = root.join(format!("{PREVIOUS_PREFIX}{current}{suffix}"));
        match std::fs::symlink_metadata(&candidate) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(error) => return Err(error.into()),
            Ok(_) => continue,
        }
    }
    Err(MigrateError::GateBlocked("no unused previous-PHP folder name is available; preserve existing copies and review the installation".into()))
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
    /// The journal file exists but can't be read: `error` says so, and no
    /// switch, rollback or finalize runs until it's restored.
    pub journal_unreadable: bool,
    /// Pinned builds that passed prepare for this install and the PHP it
    /// runs now, newest first: these can be switched to without preparing
    /// again.
    pub ready_to_switch: Vec<String>,
}

pub fn update_status(xampp_root: Option<&Path>, work_root: &Path) -> PhpUpdateStatus {
    let (journal, error) = match load_journal(work_root) {
        Ok(journal) => (journal, None),
        Err(e) => (None, Some(e.to_string())),
    };
    let mut status = PhpUpdateStatus {
        xampp_root: None,
        journal_unreadable: error.is_some(),
        error,
        test_instance: false,
        current_version: None,
        previous_dir: None,
        journal,
        ready_to_switch: Vec::new(),
    };
    let root = match crate::component_swap::recovery_root(
        xampp_root,
        work_root,
        crate::component_swap::Component::Php,
    )
    .or_else(|_| inventory::resolve_xampp_root(xampp_root))
    {
        Ok(root) => root,
        Err(e) => {
            status.error.get_or_insert(e.to_string());
            return status;
        }
    };
    status.test_instance = InstanceApache::for_root(&root).is_some();
    if let Some(current) = inventory::installed_php_version(&root) {
        match next_previous_dir(&root, &current) {
            Ok(path) => status.previous_dir = Some(path),
            Err(error) => {
                status.error.get_or_insert(error.to_string());
            }
        }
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

/// The app's stand-in for the CLI's `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES`:
/// the XAMPP folder typed exactly (same comparison as the automatic
/// upgrade's confirmation), asked for every time and never stored.
pub fn confirm_typed_root(typed: &str, root: &Path) -> Result<()> {
    crate::component_swap::confirm_typed_root(typed, root)
}

fn httpd_xampp_conf(root: &Path) -> PathBuf {
    root.join("apache")
        .join("conf")
        .join("extra")
        .join("httpd-xampp.conf")
}

fn website_php(targets: &[crate::health::HttpProbeTarget]) -> Option<String> {
    let first: Vec<_> = targets.iter().take(WEBSITE_PROBES).cloned().collect();
    inventory::agreed_website_php(&inventory::probe_website(&first))
}

/// Replaces updater-managed preloads, preserving custom directives.
#[cfg(test)]
pub(crate) fn add_preload_lines(text: &str, root: &Path, preload: &[String]) -> Result<String> {
    super::preload::reconcile(text, root, preload)
}

/// Compare the same status and body requirements as full-upgrade health.
pub(crate) fn http_regressions(
    before: &[crate::health::HttpProbe],
    after: &[crate::health::HttpProbe],
) -> Vec<String> {
    crate::health::regressions_http_probes(before, after)
}

/// Whether this switch records a backup of `httpd-xampp.conf`. A switch with
/// preload lines always does, even when the file doesn't change: rollback
/// reads "preload lines but no backup" as an old journal and then demands a
/// backup that was never made (or restores a stale one from an earlier,
/// unfinalized switch).
fn config_backup_needed(prepared: &Prepared) -> bool {
    prepared.apache_config.before != prepared.apache_config.after
        || !prepared.marker.preload.is_empty()
}

fn require_previous_path(root: &Path, previous: &Path) -> Result<()> {
    let inside = match previous.parent() {
        Some(parent) => {
            crate::safety_io::normalized(parent)? == crate::safety_io::normalized(root)?
        }
        None => false,
    };
    let named = previous
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(PREVIOUS_PREFIX));
    if !inside || !named {
        return Err(MigrateError::GateBlocked(
            "the previous PHP path must be this install's own php-previous folder".into(),
        ));
    }
    Ok(())
}

fn backup_config(journal: &mut SwitchJournal, work_root: &Path) -> Result<()> {
    let backup = work_root.join(BACKUP_DIR).join("httpd-xampp.conf");
    crate::safety_io::atomic_write(
        &backup,
        &std::fs::read(httpd_xampp_conf(&journal.xampp_root))?,
    )?;
    journal.config_backup = Some(backup);
    journal.save(work_root)
}

/// Verify binary identity, falling back to the version for legacy journals.
fn verify_php_identity(dir: &Path, version: &str, expected_hash: Option<&str>) -> Result<()> {
    let verified = match expected_hash {
        Some(expected) => {
            crate::hash::sha256_file(&dir.join("php.exe")).is_ok_and(|actual| actual == expected)
        }
        None => dir
            .parent()
            .and_then(inventory::installed_php_version)
            .zip(PhpVersion::parse(version))
            .is_some_and(|(actual, expected)| actual.same_release(&expected)),
    };
    if !verified {
        return Err(MigrateError::GateBlocked(format!(
            "could not verify PHP {version} in {}; preserve the recovery folders and restore the recorded PHP before retrying",
            dir.display()
        )));
    }
    Ok(())
}

/// What rollback writes to `httpd-xampp.conf`, worked out before anything
/// stops. The backup as it was when the file is still what the switch wrote
/// (or a legacy journal can't tell); otherwise the file was edited since, so
/// only the updater's preload lines go back to how they were.
fn config_to_restore(
    journal: &SwitchJournal,
    backup_path: &Path,
    backup: Vec<u8>,
) -> Result<Vec<u8>> {
    let Some(after) = journal.config_after_sha256.as_deref() else {
        return Ok(backup);
    };
    let current = match std::fs::read(httpd_xampp_conf(&journal.xampp_root)) {
        Ok(current) => current,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(backup),
        Err(e) => return Err(e.into()),
    };
    if current == backup || crate::hash::sha256_bytes(&current) == after {
        return Ok(backup);
    }
    let refused = || {
        MigrateError::GateBlocked(format!(
        "httpd-xampp.conf was changed after the PHP switch and its updater-managed preload lines can't be \
         identified, so rolling back would lose those changes; nothing was stopped. Compare it with {} and \
         fix it by hand, then retry",
        backup_path.display()
    ))
    };
    let current = String::from_utf8(current).map_err(|_| refused())?;
    let before = String::from_utf8(backup).map_err(|_| refused())?;
    super::preload::restore_managed(&current, &before, &journal.xampp_root)
        .map(String::into_bytes)
        .map_err(|_| refused())
}

/// Puts the previous PHP back, whatever step the journal reached. Never
/// cancellable: stopping between its renames is worse than finishing.
/// Whether Apache runs now, in words, for every outcome that leaves the
/// previous PHP to be put back by hand.
fn apache_state_phrase(control: &dyn ApacheControl) -> String {
    match control.running() {
        Ok(true) => format!("{} is running", control.describe()),
        Ok(false) => format!(
            "{} is stopped, so the sites are down; start it once the PHP folder is back",
            control.describe()
        ),
        Err(e) => format!(
            "whether {} is running can't be told ({e})",
            control.describe()
        ),
    }
}

/// Runs `check` until it passes, at most `attempts` times with `delay`
/// between: the first requests after Apache starts can be refused or slow
/// while it settles, and reading that as a regression would roll back (and
/// double the outage) for nothing. The last result stands.
fn passes_within(
    attempts: u32,
    delay: std::time::Duration,
    mut check: impl FnMut() -> Result<()>,
) -> Result<()> {
    let mut last = Ok(());
    for attempt in 1..=attempts {
        last = check();
        if last.is_ok() {
            break;
        }
        if attempt < attempts {
            std::thread::sleep(delay);
        }
    }
    last
}

const POST_START_ATTEMPTS: u32 = 6;
const POST_START_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

fn rollback_journal(
    journal: &mut SwitchJournal,
    work_root: &Path,
    control: &dyn ApacheControl,
) -> Result<()> {
    crate::jobs::uncancellable(|| rollback_steps(journal, work_root, control, false))
}

/// A rollback the operator asked for, of a PHP that may be working fine.
/// Unlike the automatic one after a failed switch, it must not trade a
/// working site for a stopped one: anything that would keep the folders from
/// being renamed refuses it before Apache is stopped, a first rename that
/// still fails starts Apache again on the PHP that is still in place, and
/// every error says whether Apache runs (pass 30 M2).
fn rollback_journal_manual(
    journal: &mut SwitchJournal,
    work_root: &Path,
    control: &dyn ApacheControl,
) -> Result<()> {
    let php = journal.xampp_root.join("php");
    for dir in [&php, &journal.previous_dir] {
        if dir.exists() {
            if let Some(reason) = crate::services::component_program_block_reason(dir, &[]) {
                return Err(MigrateError::GateBlocked(format!(
                    "{reason}; nothing was stopped or rolled back"
                )));
            }
        }
    }
    crate::jobs::uncancellable(|| rollback_steps(journal, work_root, control, true))
        .map_err(|e| MigrateError::GateBlocked(format!("{e}. {}", apache_state_phrase(control))))
}

fn rollback_steps(
    journal: &mut SwitchJournal,
    work_root: &Path,
    control: &dyn ApacheControl,
    restart_if_untouched: bool,
) -> Result<()> {
    let root = journal.xampp_root.clone();
    let php = root.join("php");
    if let Some(retained) = &journal.retained_dir {
        require_previous_path(&root, &journal.previous_dir)?;
        let expected = super::kept::version_path(&root, &journal.from_version)?;
        if crate::safety_io::normalized(retained)? != crate::safety_io::normalized(&expected)? {
            return Err(MigrateError::GateBlocked(
                "the retained PHP path does not match its version".into(),
            ));
        }
        if !journal.previous_dir.exists() && retained.exists() {
            verify_php_identity(
                retained,
                &journal.from_version,
                journal.from_php_exe_sha256.as_deref(),
            )?;
            crate::component_swap::rename_with_retry(
                retained,
                &journal.previous_dir,
                RENAME_TIMEOUT,
            )?;
        }
    }
    // A finalize that crashed after setting the folder aside leaves it under a
    // deleting-* name; put it back so the rollback can use it.
    crate::component_swap::restore_set_aside(&journal.previous_dir)?;
    if journal.previous_dir.exists() {
        // Legacy journals have no hash; the retained folder is checked after
        // it returns to its normal path, where php -v uses its own files.
        if journal.from_php_exe_sha256.is_some() {
            verify_php_identity(
                &journal.previous_dir,
                &journal.from_version,
                journal.from_php_exe_sha256.as_deref(),
            )?;
        }
    } else {
        // A missing backup is only safe if the original is already restored.
        verify_php_identity(
            &php,
            &journal.from_version,
            journal.from_php_exe_sha256.as_deref(),
        )?;
    }
    // Older journals saved the reference only after editing the config.
    // Recover their existing backup too, and fail if it cannot be read.
    let legacy_backup = work_root.join(BACKUP_DIR).join("httpd-xampp.conf");
    let config_backup = journal.config_backup.clone().or_else(|| {
        (!journal.preload.is_empty() && journal.step >= SwitchStep::NewInPlace)
            .then_some(legacy_backup)
    });
    let config_bytes = config_backup.as_ref().map(|path| {
        let backup = std::fs::read(path).map_err(|_| MigrateError::GateBlocked(
            "the Apache configuration backup is missing or unreadable; restore it before retrying PHP rollback".into()
        ))?;
        config_to_restore(journal, path, backup)
    }).transpose()?;
    let kept_return = if journal.kept && php.exists() && journal.previous_dir.exists() {
        Some(super::kept::require_unused(&root, &journal.to_version)?)
    } else {
        None
    };
    crate::jobs::report_progress("Rolling back: stopping Apache");
    // Not running is fine: it may have failed to start. Kept, so a rename
    // that then fails says why Apache may still hold the folder.
    let stop_error = control.stop().err();
    let with_stop = |e: MigrateError| match &stop_error {
        Some(stop) => MigrateError::GateBlocked(format!(
            "{e} (stopping Apache first had failed: {stop}; Apache may still be running)"
        )),
        None => e,
    };
    // The second rename may have completed before its journal write.
    if php.exists() && journal.previous_dir.exists() {
        let failed = if let Some(path) = kept_return {
            path
        } else {
            root.join(format!(
                "php-failed-{}-{}",
                journal.to_version,
                Utc::now().format("%Y%m%d-%H%M%S")
            ))
        };
        journal.failed_dir = Some(failed.clone());
        journal.save(work_root)?;
        if let Err(e) = crate::component_swap::rename_with_retry(&php, &failed, RENAME_TIMEOUT) {
            // Nothing was moved: the PHP Apache ran on is still in place.
            // A manual rollback puts the sites back up on it.
            if restart_if_untouched && stop_error.is_none() && php.join("php.exe").is_file() {
                crate::jobs::report_progress("Rollback couldn't move PHP; starting Apache again");
                let restarted = match control.start() {
                    Ok(()) => "Nothing was rolled back; Apache was started again on the PHP that is still in place".to_string(),
                    Err(start) => format!("Nothing was rolled back, and starting Apache again failed: {start}"),
                };
                return Err(MigrateError::GateBlocked(format!("{e}. {restarted}")));
            }
            return Err(with_stop(e));
        }
    }
    if !php.exists() && journal.previous_dir.exists() {
        crate::component_swap::rename_with_retry(&journal.previous_dir, &php, RENAME_TIMEOUT)
            .map_err(|e| with_stop(MigrateError::Other(format!("{e}. Manual recovery: rename {} to {}, then start Apache; do not create an empty php folder", journal.previous_dir.display(), php.display()))))?;
    }
    verify_php_identity(
        &php,
        &journal.from_version,
        journal.from_php_exe_sha256.as_deref(),
    )?;
    if let Some(bytes) = config_bytes {
        crate::safety_io::atomic_write(&httpd_xampp_conf(&root), &bytes)?;
    }
    if !journal.kept && journal.incoming_dir.exists() {
        let _ = std::fs::remove_dir_all(&journal.incoming_dir);
    }
    if !php.join("php.exe").is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "after rolling back, {} has no php.exe; put the previous PHP back by hand",
            php.display()
        )));
    }
    crate::jobs::report_progress("Rolling back: starting Apache");
    control.start().map_err(|e| {
        crate::failure_logs::append_error(
            e,
            &root,
            &[
                crate::failure_logs::Server::Apache,
                crate::failure_logs::Server::Php,
            ],
        )
    })?;
    journal.set(work_root, SwitchStep::RolledBack)
}

/// `php rollback`: put the previous PHP back after a switch (finished or
/// not). Also how an interrupted switch is recovered.
pub fn rollback(
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
) -> Result<SwitchJournal> {
    let root = crate::component_swap::recovery_root(
        xampp_root,
        work_root,
        crate::component_swap::Component::Php,
    )?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(work_root)?;
    let mut journal = load_journal(work_root)?
        .filter(SwitchJournal::is_open)
        .ok_or_else(|| MigrateError::GateBlocked("there's no PHP switch to roll back".into()))?;
    if crate::safety_io::normalized(&journal.xampp_root)? != crate::safety_io::normalized(&root)? {
        return Err(MigrateError::GateBlocked(format!(
            "the PHP switch in progress is for {}, not {}",
            journal.xampp_root.display(),
            root.display()
        )));
    }
    let control = apache_control_confirmed(&root, typed_root, allow_production_writes)?;
    rollback_journal_manual(&mut journal, work_root, control.as_ref())?;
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
pub fn finalize(
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_path: Option<&str>,
    delete_old: bool,
    allow_production_writes: bool,
) -> Result<FinalizeReport> {
    finalize_with_keep(
        xampp_root,
        work_root,
        typed_path,
        delete_old,
        false,
        allow_production_writes,
    )
}

pub fn finalize_with_keep(
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_path: Option<&str>,
    delete_old: bool,
    keep_version: bool,
    allow_production_writes: bool,
) -> Result<FinalizeReport> {
    if delete_old && keep_version {
        return Err(MigrateError::GateBlocked(
            "choose either Keep installed or Delete, not both".into(),
        ));
    }
    let root = std::path::absolute(inventory::resolve_xampp_root(xampp_root)?)?;
    crate::safety_io::separate(&root, work_root)?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(work_root)?;
    if delete_old || keep_version {
        crate::component_swap::authorize_retained_delete(
            &root,
            typed_path,
            allow_production_writes,
            "PHP",
        )?;
    }
    let mut journal = load_journal(work_root)?
        .ok_or_else(|| MigrateError::GateBlocked("there's no PHP update to finalize".into()))?;
    if crate::safety_io::normalized(&journal.xampp_root)? != crate::safety_io::normalized(&root)? {
        return Err(MigrateError::GateBlocked(
            "the PHP journal belongs to a different XAMPP installation; nothing was finalized"
                .into(),
        ));
    }
    if !matches!(journal.step, SwitchStep::Switched | SwitchStep::RolledBack) {
        return Err(MigrateError::GateBlocked(
            "the PHP switch didn't finish; roll it back (`php rollback`) before finalizing".into(),
        ));
    }
    let (version, hash) = if journal.step == SwitchStep::Switched {
        (&journal.to_version, journal.to_php_exe_sha256.as_deref())
    } else {
        (
            &journal.from_version,
            journal.from_php_exe_sha256.as_deref(),
        )
    };
    verify_php_identity(&root.join("php"), version, hash)?;
    if (journal.kept || journal.retained_dir.is_some()) && delete_old {
        return Err(MigrateError::GateBlocked("finalizing a kept-version switch preserves both versions; remove a version from Versions instead".into()));
    }
    if (keep_version || journal.retained_dir.is_some()) && !journal.kept {
        require_previous_path(&root, &journal.previous_dir)?;
        if journal.step != SwitchStep::Switched {
            return Err(MigrateError::GateBlocked(
                "only a successfully switched old PHP can be kept installed".into(),
            ));
        }
        let destination = super::kept::version_path(&root, &journal.from_version)?;
        if let Some(recorded) = &journal.retained_dir {
            if crate::safety_io::normalized(recorded)?
                != crate::safety_io::normalized(&destination)?
            {
                return Err(MigrateError::GateBlocked(
                    "the Keep installed destination does not match the recorded version".into(),
                ));
            }
        }
        if journal.retained_dir.is_none() {
            super::kept::require_unused(&root, &journal.from_version)?;
            crate::file_inventory::FileInventory::capture(&journal.previous_dir)?;
            verify_php_identity(
                &journal.previous_dir,
                &journal.from_version,
                journal.from_php_exe_sha256.as_deref(),
            )?;
            journal.retained_dir = Some(destination.clone());
            journal.save(work_root)?;
        }
        if journal.previous_dir.exists() {
            super::kept::require_unused(&root, &journal.from_version)?;
            std::fs::create_dir_all(root.join(super::kept::DIRECTORY))?;
            crate::component_swap::rename_with_retry(
                &journal.previous_dir,
                &destination,
                RENAME_TIMEOUT,
            )?;
        }
        verify_php_identity(
            &destination,
            &journal.from_version,
            journal.from_php_exe_sha256.as_deref(),
        )?;
    }
    let old = match journal.step {
        SwitchStep::Switched => Some(
            journal
                .retained_dir
                .clone()
                .unwrap_or_else(|| journal.previous_dir.clone()),
        ),
        _ => journal.failed_dir.clone(),
    };
    let mut deleted = Vec::new();
    let mut kept = Vec::new();
    let mut set_aside = None;
    if let Some(dir) = old.filter(|d| d.exists()) {
        let inside = dir.parent().is_some_and(|p| {
            crate::safety_io::normalized(p).ok() == crate::safety_io::normalized(&root).ok()
        });
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let ours = name.starts_with(PREVIOUS_PREFIX) || name.starts_with("php-failed-");
        if delete_old && inside && ours {
            set_aside = Some(crate::component_swap::set_aside_for_deletion(&dir)?);
            deleted.push(dir);
        } else {
            kept.push(dir);
        }
    }
    let reports = work_root.join("reports");
    let archived = reports.join(format!(
        "php-update-journal-{}-{:016x}.json",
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
        let _ = std::fs::remove_dir_all(work_root.join(BACKUP_DIR));
        Ok(())
    })?;
    Ok(FinalizeReport {
        deleted,
        kept,
        journal_archived_to: archived,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_recovery_at_every_rename_boundary_preserves_both_versions() {
        for step in [
            SwitchStep::Started,
            SwitchStep::ApacheStopped,
            SwitchStep::OldMovedAside,
            SwitchStep::NewInPlace,
            SwitchStep::ConfigEdited,
            SwitchStep::ApacheStarted,
            SwitchStep::Switched,
        ] {
            let f = RecoveryFixture::new();
            let mut j = f.journal(step);
            j.kept = true;
            j.previous_dir = super::super::kept::require_unused(&f.root, &j.from_version).unwrap();
            j.incoming_dir = super::super::kept::require_unused(&f.root, &j.to_version).unwrap();
            std::fs::create_dir_all(&j.incoming_dir).unwrap();
            std::fs::write(j.incoming_dir.join("php.exe"), "new PHP").unwrap();
            std::fs::write(j.incoming_dir.join("php.ini"), "target settings").unwrap();
            if step >= SwitchStep::OldMovedAside {
                std::fs::rename(f.root.join("php"), &j.previous_dir).unwrap();
            }
            if step >= SwitchStep::NewInPlace {
                std::fs::rename(&j.incoming_dir, f.root.join("php")).unwrap();
            }
            j.save(&f.work).unwrap();
            assert_eq!(
                crate::component_swap::recovery_root(
                    Some(&f.root),
                    &f.work,
                    crate::component_swap::Component::Php
                )
                .unwrap(),
                f.root
            );
            rollback_journal(&mut j, &f.work, &FakeApache::default()).unwrap();
            assert_eq!(
                std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
                "old PHP"
            );
            assert_eq!(
                std::fs::read_to_string(j.incoming_dir.join("php.exe")).unwrap(),
                "new PHP"
            );
            assert_eq!(
                std::fs::read_to_string(j.incoming_dir.join("php.ini")).unwrap(),
                "target settings"
            );
            assert!(!j.previous_dir.exists());
            assert_eq!(j.step, SwitchStep::RolledBack);
        }
    }

    #[test]
    fn interrupted_keep_can_still_roll_back() {
        let f = RecoveryFixture::new();
        let mut j = f.journal(SwitchStep::Switched);
        f.swap_without_recording(&j);
        let retained = super::super::kept::require_unused(&f.root, &j.from_version).unwrap();
        j.retained_dir = Some(retained.clone());
        j.save(&f.work).unwrap();
        std::fs::create_dir_all(retained.parent().unwrap()).unwrap();
        std::fs::rename(&j.previous_dir, &retained).unwrap();
        rollback_journal(&mut j, &f.work, &FakeApache::default()).unwrap();
        assert_eq!(
            std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
            "old PHP"
        );
        assert!(!retained.exists());
    }

    #[test]
    fn kept_journal_refuses_a_path_outside_the_version_collection() {
        let f = RecoveryFixture::new();
        let mut j = f.journal(SwitchStep::Started);
        j.kept = true;
        j.previous_dir = super::super::kept::require_unused(&f.root, &j.from_version).unwrap();
        j.incoming_dir = f.base.join("unrelated-php");
        j.save(&f.work).unwrap();
        assert!(load_journal(&f.work)
            .unwrap_err()
            .to_string()
            .contains("outside its version collection"));
        assert_eq!(
            std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
            "old PHP"
        );
    }

    #[test]
    fn finalize_keep_installs_old_php_and_refuses_an_existing_version() {
        let f = RecoveryFixture::new();
        let mut j = f.journal(SwitchStep::Switched);
        f.swap_without_recording(&j);
        j.save(&f.work).unwrap();
        let typed = f.root.to_string_lossy();
        let previous = j.previous_dir.clone();
        let unrelated = f.base.join("unrelated");
        std::fs::create_dir_all(&unrelated).unwrap();
        std::fs::write(unrelated.join("php.exe"), "old PHP").unwrap();
        j.previous_dir = unrelated.clone();
        j.save(&f.work).unwrap();
        assert!(
            finalize_with_keep(Some(&f.root), &f.work, Some(&typed), false, true, true).is_err()
        );
        assert!(unrelated.join("php.exe").is_file());
        j.previous_dir = previous;
        j.save(&f.work).unwrap();
        let destination = super::super::kept::require_unused(&f.root, &j.from_version).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("php.ini"), "existing kept settings").unwrap();
        assert!(
            finalize_with_keep(Some(&f.root), &f.work, Some(&typed), false, true, true).is_err()
        );
        assert!(j.previous_dir.join("php.exe").is_file());
        assert_eq!(
            std::fs::read_to_string(destination.join("php.ini")).unwrap(),
            "existing kept settings"
        );
        std::fs::remove_file(destination.join("php.ini")).unwrap();
        std::fs::remove_dir(&destination).unwrap();
        // A failed archive preserves the Keep intent and both PHP builds.
        std::fs::write(f.work.join("reports"), "blocked archive").unwrap();
        assert!(
            finalize_with_keep(Some(&f.root), &f.work, Some(&typed), false, true, true).is_err()
        );
        assert!(destination.join("php.exe").is_file());
        assert!(load_journal(&f.work)
            .unwrap()
            .unwrap()
            .retained_dir
            .is_some());
        std::fs::remove_file(f.work.join("reports")).unwrap();
        let report =
            finalize_with_keep(Some(&f.root), &f.work, Some(&typed), false, true, true).unwrap();
        assert_eq!(report.kept, vec![destination]);
        assert!(report.deleted.is_empty());
        assert!(!journal_path(&f.work).exists());
        assert_eq!(
            std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
            "new PHP"
        );
    }

    struct RecoveryFixture {
        base: PathBuf,
        root: PathBuf,
        work: PathBuf,
    }

    impl RecoveryFixture {
        fn new() -> Self {
            let base = std::env::temp_dir()
                .join(format!("xampp-php-recovery-{:016x}", rand::random::<u64>()));
            let root = base.join("instance");
            let work = base.join("work");
            std::fs::create_dir_all(root.join("php")).unwrap();
            std::fs::create_dir_all(root.join("mysql")).unwrap();
            std::fs::create_dir_all(root.join("htdocs")).unwrap();
            std::fs::create_dir_all(httpd_xampp_conf(&root).parent().unwrap()).unwrap();
            std::fs::create_dir_all(&work).unwrap();
            std::fs::write(root.join("php/php.exe"), "old PHP").unwrap();
            std::fs::write(httpd_xampp_conf(&root), "old config").unwrap();
            Self { base, root, work }
        }

        fn journal(&self, step: SwitchStep) -> SwitchJournal {
            SwitchJournal {
                kept: false,
                retained_dir: None,
                xampp_root: self.root.clone(),
                test_instance: true,
                from_version: "8.2.12".into(),
                to_version: "8.3.30".into(),
                from_php_exe_sha256: Some(
                    crate::hash::sha256_file(&self.root.join("php/php.exe"))
                        .unwrap_or_else(|_| crate::hash::sha256_bytes(b"old PHP")),
                ),
                to_php_exe_sha256: Some(crate::hash::sha256_bytes(b"new PHP")),
                previous_dir: self.root.join("php-previous-8.2.12"),
                incoming_dir: self.root.join("php-incoming-8.3.30"),
                failed_dir: None,
                config_backup: None,
                config_after_sha256: None,
                preload: Vec::new(),
                step,
                message: None,
                started_at: Utc::now(),
                updated_at: Utc::now(),
            }
        }

        fn swap_without_recording(&self, journal: &SwitchJournal) {
            std::fs::rename(self.root.join("php"), &journal.previous_dir).unwrap();
            std::fs::create_dir_all(self.root.join("php")).unwrap();
            std::fs::write(self.root.join("php/php.exe"), "new PHP").unwrap();
        }
    }

    impl Drop for RecoveryFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[derive(Default)]
    struct FakeApache {
        starts: std::cell::Cell<usize>,
    }
    impl ApacheControl for FakeApache {
        fn stop(&self) -> Result<()> {
            Ok(())
        }
        fn start(&self) -> Result<()> {
            self.starts.set(self.starts.get() + 1);
            Ok(())
        }
        fn config_test(&self) -> Result<()> {
            Ok(())
        }
        fn running(&self) -> Result<bool> {
            Ok(true)
        }
        fn describe(&self) -> String {
            "fixture Apache".into()
        }
    }

    #[test]
    fn invalid_current_apache_configuration_refuses_before_copying_or_stopping() {
        struct BrokenApache;
        impl ApacheControl for BrokenApache {
            fn stop(&self) -> Result<()> {
                panic!("must not stop Apache")
            }
            fn start(&self) -> Result<()> {
                panic!("must not start Apache")
            }
            fn config_test(&self) -> Result<()> {
                Err(MigrateError::Other(
                    "syntax error in existing configuration".into(),
                ))
            }
            fn running(&self) -> Result<bool> {
                Ok(true)
            }
            fn describe(&self) -> String {
                "broken fixture".into()
            }
        }
        let f = RecoveryFixture::new();
        let before = crate::file_inventory::FileInventory::capture(&f.root).unwrap();
        let error =
            check_before_incoming_copy(&f.root, &f.base.join("no-prepared-copy"), &BrokenApache)
                .unwrap_err()
                .to_string();
        assert!(
            error.contains("syntax error") && error.contains("nothing was stopped or copied"),
            "{error}"
        );
        before.verify(&f.root).unwrap();
        assert!(!journal_path(&f.work).exists());
    }

    #[test]
    fn retained_php_copies_get_unused_names_and_do_not_replace_journal_gates() {
        let f = RecoveryFixture::new();
        let current = PhpVersion::parse("8.2.12").unwrap();
        assert_eq!(
            next_previous_dir(&f.root, &current).unwrap(),
            f.root.join("php-previous-8.2.12")
        );
        for name in [
            "php-previous-8.2.12",
            "php-previous-8.2.12-2",
            "php-previous-8.1.0",
        ] {
            std::fs::create_dir_all(f.root.join(name)).unwrap();
            std::fs::write(f.root.join(name).join("keep.txt"), name).unwrap();
        }
        // Occupied files also reserve their names; never overwrite/remove them.
        std::fs::write(f.root.join("php-previous-8.2.12-3"), "keep file").unwrap();
        assert_eq!(
            next_previous_dir(&f.root, &current).unwrap(),
            f.root.join("php-previous-8.2.12-4")
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("php-previous-8.2.12-3")).unwrap(),
            "keep file"
        );
        let instance = super::super::test_instance::TestInstance {
            source: f.base.join("unused-source"),
            port: 18189,
            ssl_port: None,
            created_at: Utc::now(),
        };
        std::fs::write(
            f.root.join(super::super::test_instance::MARKER_FILE),
            serde_json::to_vec(&instance).unwrap(),
        )
        .unwrap();
        release::save_pin(
            &f.work,
            PhpRelease {
                version: "8.3.30".into(),
                build: "fixture".into(),
                zip_name: "fixture.zip".into(),
                download_urls: Vec::new(),
                expected_sha256: String::new(),
                zip_size_bytes: None,
            },
        )
        .unwrap();
        // Stop at a later read-only validation: no executable, HTTP, service or database.
        std::fs::remove_file(f.root.join("php/php.exe")).unwrap();
        let run = || {
            run_php_switch(SwitchOptions {
                xampp_root: Some(&f.root),
                work_root: &f.work,
                version: "8.3.30",
                auto_rollback: true,
                typed_root: "",
                allow_production_writes: false,
            })
            .unwrap_err()
            .to_string()
        };
        assert!(run().contains("couldn't read this install's PHP version"));
        for (step, reason) in [
            (SwitchStep::Started, "unfinished"),
            (SwitchStep::Switched, "waiting to be finalized"),
        ] {
            f.journal(step).save(&f.work).unwrap();
            assert!(run().contains(reason));
        }
        std::fs::write(journal_path(&f.work), "invalid journal").unwrap();
        assert!(run().contains("unreadable"));
        assert_eq!(
            std::fs::read_to_string(f.root.join("php-previous-8.2.12/keep.txt")).unwrap(),
            "php-previous-8.2.12"
        );
    }

    #[test]
    fn unreadable_journal_is_reported_not_treated_as_no_update() {
        let f = RecoveryFixture::new();
        std::fs::write(journal_path(&f.work), "invalid journal").unwrap();
        let status = update_status(Some(&f.root), &f.work);
        assert!(status.journal_unreadable && status.journal.is_none());
        assert!(
            status
                .error
                .as_deref()
                .is_some_and(|e| e.contains("unreadable")),
            "{:?}",
            status.error
        );
        let rolled = rollback(Some(&f.root), &f.work, "", false)
            .unwrap_err()
            .to_string();
        assert!(rolled.contains("unreadable"), "{rolled}");
        let finalized = finalize(Some(&f.root), &f.work, None, false, false)
            .unwrap_err()
            .to_string();
        assert!(finalized.contains("unreadable"), "{finalized}");
        assert_eq!(
            std::fs::read_to_string(journal_path(&f.work)).unwrap(),
            "invalid journal"
        );
        let _ = std::fs::remove_dir_all(&f.base);
    }

    #[test]
    fn suffixed_backup_recovery_restores_only_this_updates_php() {
        for step in [SwitchStep::ApacheStopped, SwitchStep::OldMovedAside] {
            let f = RecoveryFixture::new();
            let retained = f.root.join("php-previous-8.2.12");
            std::fs::create_dir_all(&retained).unwrap();
            std::fs::write(retained.join("php.exe"), "older retained PHP").unwrap();
            let mut journal = f.journal(step);
            journal.previous_dir =
                next_previous_dir(&f.root, &PhpVersion::parse("8.2.12").unwrap()).unwrap();
            assert_eq!(journal.previous_dir, f.root.join("php-previous-8.2.12-2"));
            journal.save(&f.work).unwrap();
            if step == SwitchStep::ApacheStopped {
                std::fs::rename(f.root.join("php"), &journal.previous_dir).unwrap();
            } else {
                f.swap_without_recording(&journal);
            }
            rollback_journal(
                &mut load_journal(&f.work).unwrap().unwrap(),
                &f.work,
                &FakeApache::default(),
            )
            .unwrap();
            assert_eq!(
                std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
                "old PHP"
            );
            assert_eq!(
                std::fs::read_to_string(retained.join("php.exe")).unwrap(),
                "older retained PHP"
            );
            let report = finalize(
                Some(&f.root),
                &f.work,
                Some(&f.root.to_string_lossy()),
                true,
                true,
            )
            .unwrap();
            assert!(retained.exists());
            assert!(!report.deleted.contains(&retained));
            assert!(report.journal_archived_to.exists());
        }
    }

    #[test]
    fn sequential_finalizations_preserve_older_php_and_archive_each_exact_backup() {
        let f = RecoveryFixture::new();
        let retained = f.root.join("php-previous-8.2.12");
        std::fs::create_dir_all(&retained).unwrap();
        std::fs::write(retained.join("php.exe"), "older retained PHP").unwrap();
        let mut first = f.journal(SwitchStep::Switched);
        first.previous_dir =
            next_previous_dir(&f.root, &PhpVersion::parse("8.2.12").unwrap()).unwrap();
        f.swap_without_recording(&first);
        first.save(&f.work).unwrap();
        let kept = finalize(Some(&f.root), &f.work, None, false, false).unwrap();
        assert_eq!(kept.kept, vec![first.previous_dir.clone()]);
        assert!(first.previous_dir.exists());
        // A later update keeps its own copy and can delete only that copy.
        let mut second = f.journal(SwitchStep::Switched);
        second.from_version = "8.3.30".into();
        second.to_version = "8.4.0".into();
        second.previous_dir =
            next_previous_dir(&f.root, &PhpVersion::parse("8.3.30").unwrap()).unwrap();
        f.swap_without_recording(&second);
        second.save(&f.work).unwrap();
        let deleted = finalize(
            Some(&f.root),
            &f.work,
            Some(&f.root.to_string_lossy()),
            true,
            true,
        )
        .unwrap();
        assert_eq!(deleted.deleted, vec![second.previous_dir.clone()]);
        assert_ne!(kept.journal_archived_to, deleted.journal_archived_to);
        for (path, expected) in [
            (&kept.journal_archived_to, &first.previous_dir),
            (&deleted.journal_archived_to, &second.previous_dir),
        ] {
            let journal: SwitchJournal =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(&journal.previous_dir, expected);
        }
        assert_eq!(
            std::fs::read_to_string(retained.join("php.exe")).unwrap(),
            "older retained PHP"
        );
        assert_eq!(
            std::fs::read_to_string(first.previous_dir.join("php.exe")).unwrap(),
            "old PHP"
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
            "new PHP"
        );
    }

    #[cfg(windows)]
    #[test]
    fn finalize_never_leaves_a_half_deleted_copy_under_an_open_journal() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = RecoveryFixture::new();
        let mut journal = f.journal(SwitchStep::Switched);
        f.swap_without_recording(&journal);
        journal.save(&f.work).unwrap();
        let typed = f.root.to_string_lossy().into_owned();
        // A scanner holding a file: the folder can't be set aside, so the
        // journal stays open and the retained copy stays whole.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(journal.previous_dir.join("php.exe"))
            .unwrap();
        assert!(finalize(Some(&f.root), &f.work, Some(&typed), true, true).is_err());
        assert!(journal_path(&f.work).exists());
        assert_eq!(
            std::fs::read_to_string(journal.previous_dir.join("php.exe")).unwrap(),
            "old PHP"
        );
        drop(held);
        let report = finalize(Some(&f.root), &f.work, Some(&typed), true, true).unwrap();
        assert_eq!(report.deleted, vec![journal.previous_dir.clone()]);
        assert!(!journal.previous_dir.exists() && !journal_path(&f.work).exists());
        assert!(
            crate::component_swap::leftover_dirs(&f.root).is_empty(),
            "set-aside folder left behind"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_journal_that_wont_close_keeps_the_previous_php_for_rollback() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = RecoveryFixture::new();
        let mut journal = f.journal(SwitchStep::Switched);
        f.swap_without_recording(&journal);
        journal.save(&f.work).unwrap();
        let typed = f.root.to_string_lossy().into_owned();
        // A scanner holding the journal: it can't be archived, so finalize
        // fails and the retained copy must be back where the journal says.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(journal_path(&f.work))
            .unwrap();
        let error = finalize(Some(&f.root), &f.work, Some(&typed), true, true)
            .unwrap_err()
            .to_string();
        drop(held);
        assert!(!error.contains("by hand"), "{error}");
        assert_eq!(
            load_journal(&f.work).unwrap().unwrap().step,
            SwitchStep::Switched
        );
        assert_eq!(
            std::fs::read_to_string(journal.previous_dir.join("php.exe")).unwrap(),
            "old PHP"
        );
        assert!(crate::component_swap::leftover_dirs(&f.root).is_empty());
        let report = finalize(Some(&f.root), &f.work, Some(&typed), true, true).unwrap();
        assert_eq!(report.deleted, vec![journal.previous_dir.clone()]);
    }

    #[test]
    fn public_recovery_keeps_missing_php_visible_and_reaches_authorization() {
        let f = RecoveryFixture::new();
        let mut j = f.journal(SwitchStep::OldMovedAside);
        std::fs::rename(f.root.join("php"), &j.previous_dir).unwrap();
        j.save(&f.work).unwrap();
        let status = update_status(None, &f.work);
        assert_eq!(status.xampp_root.as_ref(), Some(&f.root));
        assert!(status.journal.is_some());
        let error = rollback(None, &f.work, &f.root.to_string_lossy(), false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("authorization"), "{error}");
        assert!(j.previous_dir.join("php.exe").is_file());
        assert!(crate::component_swap::recovery_root(
            Some(&f.base.join("other")),
            &f.work,
            crate::component_swap::Component::Php
        )
        .is_err());
    }

    #[test]
    fn recovery_restores_php_when_either_rename_outpaces_the_journal() {
        for step in [SwitchStep::ApacheStopped, SwitchStep::OldMovedAside] {
            let f = RecoveryFixture::new();
            let mut j = f.journal(step);
            j.save(&f.work).unwrap();
            if step == SwitchStep::ApacheStopped {
                std::fs::rename(f.root.join("php"), &j.previous_dir).unwrap();
            } else {
                f.swap_without_recording(&j);
            }
            let mut recovered = load_journal(&f.work).unwrap().unwrap();
            rollback_journal(&mut recovered, &f.work, &FakeApache::default()).unwrap();
            assert_eq!(
                std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
                "old PHP"
            );
            assert_eq!(
                load_journal(&f.work).unwrap().unwrap().step,
                SwitchStep::RolledBack
            );
            assert!(!j.previous_dir.exists());
        }
    }

    #[test]
    fn config_backup_is_durable_before_the_edit_and_recovery_restores_it() {
        for preload in [Vec::new(), vec!["new.dll".into()]] {
            let f = RecoveryFixture::new();
            let mut j = f.journal(SwitchStep::NewInPlace);
            j.preload = preload;
            backup_config(&mut j, &f.work).unwrap();
            f.swap_without_recording(&j);
            std::fs::write(httpd_xampp_conf(&f.root), "new LoadFile config").unwrap();
            let mut recovered = load_journal(&f.work).unwrap().unwrap();
            assert!(recovered.config_backup.is_some());
            rollback_journal(&mut recovered, &f.work, &FakeApache::default()).unwrap();
            assert_eq!(
                std::fs::read_to_string(httpd_xampp_conf(&f.root)).unwrap(),
                "old config"
            );
            assert_eq!(
                std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
                "old PHP"
            );
        }
    }

    #[test]
    fn rollback_keeps_config_edits_made_after_the_switch() {
        let f = RecoveryFixture::new();
        let fwd = f.root.to_string_lossy().replace('\\', "/");
        let before = format!("LoadFile \"{fwd}/php/php8ts.dll\"\n");
        std::fs::write(httpd_xampp_conf(&f.root), &before).unwrap();
        let after =
            super::super::preload::reconcile(&before, &f.root, &["libssh2.dll".into()]).unwrap();
        let mut j = f.journal(SwitchStep::Switched);
        j.preload = vec!["libssh2.dll".into()];
        j.config_after_sha256 = Some(crate::hash::sha256_bytes(after.as_bytes()));
        backup_config(&mut j, &f.work).unwrap();
        f.swap_without_recording(&j);
        // Untouched since the switch: the backup goes back byte for byte.
        std::fs::write(httpd_xampp_conf(&f.root), &after).unwrap();
        assert_eq!(
            config_to_restore(&j, Path::new("backup"), before.clone().into_bytes()).unwrap(),
            before.as_bytes()
        );
        // Edited since: the edit stays, the updater's preload goes.
        let edited = format!("Alias /extra \"C:/extra\"\n{after}");
        std::fs::write(httpd_xampp_conf(&f.root), &edited).unwrap();
        rollback_journal(&mut j, &f.work, &FakeApache::default()).unwrap();
        assert_eq!(
            std::fs::read_to_string(httpd_xampp_conf(&f.root)).unwrap(),
            format!("Alias /extra \"C:/extra\"\n{before}")
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
            "old PHP"
        );
    }

    /// Pass 30 M2: a manual rollback whose first rename is blocked by an open
    /// file leaves the working new PHP in place and starts Apache again,
    /// instead of leaving the sites down.
    #[cfg(windows)]
    #[test]
    fn a_manual_rollback_that_cant_move_php_starts_apache_again() {
        let f = RecoveryFixture::new();
        let mut j = f.journal(SwitchStep::Switched);
        f.swap_without_recording(&j);
        // Something still has a file inside the new php folder open.
        let held = std::fs::File::open(f.root.join("php/php.exe")).unwrap();
        let control = FakeApache::default();
        let error = rollback_journal_manual(&mut j, &f.work, &control)
            .unwrap_err()
            .to_string();
        drop(held);
        assert!(error.contains("Apache was started again"), "{error}");
        assert!(error.contains("fixture Apache is running"), "{error}");
        assert_eq!(control.starts.get(), 1);
        assert_eq!(
            std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
            "new PHP",
            "the PHP Apache ran on stays in place"
        );
        assert!(j.previous_dir.join("php.exe").is_file());
        // With the handle closed, the same rollback goes through.
        rollback_journal_manual(&mut j, &f.work, &control).unwrap();
        assert_eq!(
            std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
            "old PHP"
        );
    }

    #[test]
    fn rollback_refuses_before_stopping_when_an_edited_config_cant_be_reconciled() {
        let f = RecoveryFixture::new();
        let mut j = f.journal(SwitchStep::Switched);
        j.preload = vec!["libssh2.dll".into()];
        j.config_after_sha256 = Some(crate::hash::sha256_bytes(b"what the switch wrote"));
        backup_config(&mut j, &f.work).unwrap();
        f.swap_without_recording(&j);
        // The updater's block was edited by hand and lost its end marker.
        let damaged = "# BEGIN xampp-toolbox PHP DLL preloads\nhand-edited\n";
        std::fs::write(httpd_xampp_conf(&f.root), damaged).unwrap();
        let control = FakeApache::default();
        let error = rollback_journal(&mut j, &f.work, &control)
            .unwrap_err()
            .to_string();
        assert!(error.contains("changed after the PHP switch"), "{error}");
        assert_eq!(control.starts.get(), 0);
        assert_eq!(
            std::fs::read_to_string(httpd_xampp_conf(&f.root)).unwrap(),
            damaged
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
            "new PHP"
        );
    }

    #[test]
    fn a_switch_with_preloads_records_a_backup_even_when_the_config_is_unchanged() {
        let prepared = |before: &str, after: &str, preload: Vec<String>| Prepared {
            dir: PathBuf::from("php-incoming"),
            marker: super::super::prepare::PreparedMarker {
                test_server_passed: true,
                version: "8.3.30".into(),
                xampp_root: PathBuf::from("root"),
                from_version: "8.2.12".into(),
                ready: true,
                preload,
                prepared_at: Utc::now(),
                files: None,
                source_ini_sha256: None,
                source_apache_sha256: None,
                apache_config_sha256: None,
                source_carry_over: None,
            },
            apache_config: super::super::preload::Plan {
                before: before.into(),
                after: after.into(),
                test_preloads: Vec::new(),
            },
        };
        // Unchanged file, preload lines already there: still backed up, so a
        // rollback isn't mistaken for an old journal that lacks its backup.
        assert!(config_backup_needed(&prepared(
            "same",
            "same",
            vec!["a.dll".into()]
        )));
        assert!(config_backup_needed(&prepared("old", "new", Vec::new())));
        assert!(!config_backup_needed(&prepared("same", "same", Vec::new())));
    }

    #[test]
    fn rollback_works_when_preload_lines_were_already_in_the_unchanged_config() {
        // A same-line switch: the managed preload block is already there, so
        // the switch doesn't rewrite the file but still records a backup.
        let f = RecoveryFixture::new();
        let mut j = f.journal(SwitchStep::NewInPlace);
        j.preload = vec!["new.dll".into()];
        j.config_after_sha256 = Some(crate::hash::sha256_bytes(b"old config"));
        backup_config(&mut j, &f.work).unwrap();
        f.swap_without_recording(&j);
        let control = FakeApache::default();
        rollback_journal(&mut j, &f.work, &control).unwrap();
        assert_eq!(
            std::fs::read_to_string(f.root.join("php/php.exe")).unwrap(),
            "old PHP"
        );
        assert_eq!(
            std::fs::read_to_string(httpd_xampp_conf(&f.root)).unwrap(),
            "old config"
        );
    }

    #[test]
    fn recovery_reads_legacy_backup_and_refuses_a_missing_required_backup() {
        let f = RecoveryFixture::new();
        let mut j = f.journal(SwitchStep::NewInPlace);
        j.preload = vec!["new.dll".into()];
        f.swap_without_recording(&j);
        j.save(&f.work).unwrap();
        let control = FakeApache::default();
        assert!(rollback_journal(&mut j, &f.work, &control).is_err());
        assert_eq!(control.starts.get(), 0);
        assert!(j.previous_dir.exists());
        let backup = f.work.join(BACKUP_DIR).join("httpd-xampp.conf");
        crate::safety_io::atomic_write(&backup, b"old config").unwrap();
        std::fs::write(httpd_xampp_conf(&f.root), "new config").unwrap();
        rollback_journal(&mut j, &f.work, &control).unwrap();
        assert_eq!(
            std::fs::read_to_string(httpd_xampp_conf(&f.root)).unwrap(),
            "old config"
        );
    }

    #[test]
    fn health_regressions_include_client_errors_body_failures_and_missing_probes() {
        let mut body = probe("/body", Some(200));
        body.required_body_contains = Some("logged in".into());
        body.body_contains_match = Some(true);
        let mut lost_body = body.clone();
        lost_body.body_contains_match = Some(false);
        let before = vec![
            probe("/404", Some(200)),
            probe("/403", Some(200)),
            body,
            probe("/missing", Some(200)),
            probe("/already-broken", Some(404)),
        ];
        let after = vec![
            lost_body,
            probe("/403", Some(403)),
            probe("/404", Some(404)),
            probe("/already-broken", Some(500)),
        ];
        let failures = http_regressions(&before, &after);
        assert_eq!(failures.len(), 4, "{failures:?}");
        assert!(failures.iter().any(|f| f.contains("body no longer")));
        assert!(failures.iter().any(|f| f.contains("not checked")));
    }

    #[test]
    fn prepared_integrity_rejects_changed_files_source_configs_and_legacy_markers() {
        let f = RecoveryFixture::new();
        std::fs::write(f.root.join("php/php.ini"), "old ini").unwrap();
        let extra_paths = [
            "pear/Package.php",
            "extras/browscap.ini",
            "custom/current.txt",
        ];
        for relative in extra_paths {
            let source = f.root.join("php").join(relative);
            std::fs::create_dir_all(source.parent().unwrap()).unwrap();
            std::fs::write(source, "old data").unwrap();
        }
        let release = PhpRelease {
            version: "8.3.30".into(),
            build: "fixture".into(),
            zip_name: "fixture.zip".into(),
            download_urls: Vec::new(),
            expected_sha256: String::new(),
            zip_size_bytes: None,
        };
        let dir = release::extracted_dir(&f.work, &release);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(PREPARED_FILE_CHECK), "good DLL").unwrap();
        std::fs::write(dir.join("php.ini"), "prepared ini").unwrap();
        let marker = super::super::prepare::PreparedMarker {
            test_server_passed: true,
            version: release.version.clone(),
            xampp_root: f.root.clone(),
            from_version: "8.2.12".into(),
            ready: true,
            preload: Vec::new(),
            prepared_at: Utc::now(),
            files: Some(crate::file_inventory::FileInventory::capture(&dir).unwrap()),
            source_ini_sha256: Some(crate::hash::sha256_file(&f.root.join("php/php.ini")).unwrap()),
            source_apache_sha256: Some(
                crate::hash::sha256_file(&httpd_xampp_conf(&f.root)).unwrap(),
            ),
            apache_config_sha256: Some(crate::hash::sha256_bytes(b"old config")),
            source_carry_over: Some(
                super::super::prepare::capture_carry_over_source(&f.root.join("php")).unwrap(),
            ),
        };
        let path = super::super::prepare::prepared_marker_path(&f.work, &release);
        std::fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
        let current = PhpVersion::parse("8.2.12").unwrap();
        assert!(check_prepared(&f.work, &release, &f.root, &current).is_ok());
        for relative in extra_paths {
            let source = f.root.join("php").join(relative);
            // Same length: counts and sizes cannot protect changed packages.
            std::fs::write(&source, "new data").unwrap();
            let error = check_prepared(&f.work, &release, &f.root, &current)
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains("changed since preparation"), "{error}");
            assert_eq!(std::fs::read(&source).unwrap(), b"new data");
            std::fs::remove_file(&source).unwrap();
            assert!(check_prepared(&f.work, &release, &f.root, &current).is_err());
            std::fs::write(source, "old data").unwrap();
        }
        for relative in ["pear/New.php", "new-package/entry.php", "new-log.txt"] {
            let source = f.root.join("php").join(relative);
            std::fs::create_dir_all(source.parent().unwrap()).unwrap();
            std::fs::write(&source, "new file").unwrap();
            assert!(check_prepared(&f.work, &release, &f.root, &current).is_err());
            std::fs::remove_file(source).unwrap();
        }
        std::fs::create_dir_all(f.root.join("php/ext")).unwrap();
        std::fs::write(
            f.root.join("php/ext/old-build.dll"),
            "runtime files are not carried over",
        )
        .unwrap();
        assert!(check_prepared(&f.work, &release, &f.root, &current).is_ok());
        let mut missing_extras = serde_json::to_value(&marker).unwrap();
        missing_extras
            .as_object_mut()
            .unwrap()
            .remove("source_carry_over");
        std::fs::write(&path, serde_json::to_vec(&missing_extras).unwrap()).unwrap();
        assert!(check_prepared(&f.work, &release, &f.root, &current)
            .err()
            .unwrap()
            .to_string()
            .contains("source extras inventory"));
        std::fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
        std::fs::write(dir.join(PREPARED_FILE_CHECK), "evil DLL").unwrap();
        assert!(check_prepared(&f.work, &release, &f.root, &current).is_err());
        std::fs::write(dir.join(PREPARED_FILE_CHECK), "good DLL").unwrap();
        let incoming = f.root.join("incoming");
        copy_tree(&dir, &incoming).unwrap();
        marker.verify_files(&incoming).unwrap();
        std::fs::write(incoming.join("extra.dll"), "unexpected").unwrap();
        assert!(marker.verify_files(&incoming).is_err());
        for rel in ["php/php.ini", "apache/conf/extra/httpd-xampp.conf"] {
            let source = f.root.join(rel);
            let original = std::fs::read(&source).unwrap();
            std::fs::write(&source, "changed").unwrap();
            assert!(check_prepared(&f.work, &release, &f.root, &current).is_err());
            std::fs::write(source, original).unwrap();
        }
        let mut old_plan = serde_json::to_value(&marker).unwrap();
        old_plan
            .as_object_mut()
            .unwrap()
            .remove("apache_config_sha256");
        std::fs::write(&path, serde_json::to_vec(&old_plan).unwrap()).unwrap();
        assert!(check_prepared(&f.work, &release, &f.root, &current)
            .err()
            .unwrap()
            .to_string()
            .contains("prepare it again"));
        let mut legacy = serde_json::to_value(marker).unwrap();
        legacy.as_object_mut().unwrap().remove("files");
        std::fs::write(path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert!(check_prepared(&f.work, &release, &f.root, &current).is_err());
    }

    const XAMPP_CONF: &str =
        "LoadFile \"D:/xampp/php/php8ts.dll\"\nLoadFile \"D:/xampp/php/libpq.dll\"\n\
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
        assert!(
            add_preload_lines("# LoadFile \"D:/xampp/php/php8ts.dll\"\n", root, &preload).is_err()
        );
    }

    fn probe(url: &str, status: Option<u16>) -> crate::health::HttpProbe {
        crate::health::HttpProbe {
            url: url.into(),
            host_header: None,
            status,
            error: status.is_none().then(|| "connection refused".to_string()),
            required_body_contains: None,
            body_contains_match: None,
            redirect_to: None,
            redirect_status: None,
            php_error: None,
            certificate_sha256: None,
        }
    }

    #[test]
    fn regressions_are_pages_that_stopped_working() {
        let before = vec![
            probe("/a", Some(200)),
            probe("/b", Some(302)),
            probe("/c", Some(500)),
            probe("/d", None),
        ];
        let after = vec![
            probe("/a", Some(500)),
            probe("/b", Some(302)),
            probe("/c", None),
            probe("/d", None),
        ];
        let r = http_regressions(&before, &after);
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].contains("/a: was HTTP 200, now HTTP 500"), "{r:?}");
    }

    #[test]
    fn the_php_switch_checks_the_typed_folder_itself_for_a_real_install() {
        let root =
            std::env::temp_dir().join(format!("xampp-php-typed-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let error = match apache_control_confirmed(&root, "C:/somewhere-else", true) {
            Ok(_) => panic!("a mismatched typed folder must refuse"),
            Err(e) => e.to_string(),
        };
        let _ = std::fs::remove_dir_all(&root);
        assert!(error.contains("doesn't match"), "{error}");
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
            "xampp-toolbox-test-php-status-{}",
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

    #[test]
    fn missing_retained_php_never_reports_rollback_until_original_is_verified() {
        let f = RecoveryFixture::new();
        let mut journal = f.journal(SwitchStep::Switched);
        std::fs::write(f.root.join("php/php.exe"), "new PHP").unwrap();
        journal.save(&f.work).unwrap();
        let control = FakeApache::default();
        assert!(rollback_journal(&mut journal, &f.work, &control)
            .unwrap_err()
            .to_string()
            .contains("could not verify PHP 8.2.12"));
        assert_eq!(control.starts.get(), 0);
        assert_eq!(
            load_journal(&f.work).unwrap().unwrap().step,
            SwitchStep::Switched
        );
        // The original may already have been restored before a crash.
        std::fs::write(f.root.join("php/php.exe"), "old PHP").unwrap();
        rollback_journal(&mut journal, &f.work, &control).unwrap();
        assert_eq!(
            load_journal(&f.work).unwrap().unwrap().step,
            SwitchStep::RolledBack
        );
    }

    #[test]
    fn finalization_refuses_other_installs_and_changed_live_php_without_archiving() {
        let f = RecoveryFixture::new();
        let other = f.base.join("other-install");
        for dir in ["apache", "mysql", "php", "htdocs"] {
            std::fs::create_dir_all(other.join(dir)).unwrap();
        }
        let mut journal = f.journal(SwitchStep::Switched);
        f.swap_without_recording(&journal);
        journal.save(&f.work).unwrap();
        assert!(finalize(Some(&other), &f.work, None, false, false)
            .unwrap_err()
            .to_string()
            .contains("different XAMPP"));
        assert!(journal_path(&f.work).exists() && journal.previous_dir.exists());
        std::fs::write(f.root.join("php/php.exe"), "unrelated PHP").unwrap();
        assert!(finalize(
            Some(&f.root),
            &f.work,
            Some(&f.root.to_string_lossy()),
            true,
            true
        )
        .is_err());
        assert!(journal_path(&f.work).exists() && journal.previous_dir.exists());
        std::fs::write(f.root.join("php/php.exe"), "new PHP").unwrap();
        assert!(finalize(Some(&f.root), &f.work, None, false, false).is_ok());
    }

    #[test]
    fn a_check_that_passes_on_a_later_attempt_is_not_a_regression() {
        let delay = std::time::Duration::from_millis(1);
        let mut calls = 0;
        let result = passes_within(6, delay, || {
            calls += 1;
            if calls < 3 {
                Err(MigrateError::GateBlocked("connection refused".into()))
            } else {
                Ok(())
            }
        });
        assert!(result.is_ok());
        assert_eq!(calls, 3, "stops at the first pass");

        // A real regression still fails, after every attempt, with the last reason.
        let mut calls = 0;
        let result = passes_within(4, delay, || {
            calls += 1;
            Err(MigrateError::GateBlocked(format!("attempt {calls} failed")))
        });
        assert_eq!(calls, 4);
        assert!(result.unwrap_err().to_string().contains("attempt 4 failed"));
    }

    #[test]
    fn needs_rollback_outcomes_say_whether_apache_is_running() {
        struct Apache(Option<bool>);
        impl ApacheControl for Apache {
            fn stop(&self) -> Result<()> {
                Ok(())
            }
            fn start(&self) -> Result<()> {
                Ok(())
            }
            fn running(&self) -> Result<bool> {
                self.0
                    .ok_or_else(|| MigrateError::Other("service list unreadable".into()))
            }
            fn config_test(&self) -> Result<()> {
                Ok(())
            }
            fn describe(&self) -> String {
                "fixture Apache".into()
            }
        }
        assert_eq!(
            apache_state_phrase(&Apache(Some(true))),
            "fixture Apache is running"
        );
        let stopped = apache_state_phrase(&Apache(Some(false)));
        assert!(
            stopped.contains("is stopped, so the sites are down"),
            "{stopped}"
        );
        assert!(apache_state_phrase(&Apache(None)).contains("can't be told"));
    }
}
