//! Journaled phpMyAdmin folder swaps. No service/config edits or database
//! migrations. Intent is durable before renames; recovery reconciles disk state.
use super::{inventory, login, prepare, storage, validate};
use crate::{file_inventory::FileInventory, MigrateError, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

const JOURNAL: &str = "phpmyadmin-update-journal.json";
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Copying,
    IncomingReady,
    OldMovePending,
    OldMovedAside,
    NewInPlace,
    Switched,
    RollingBack,
    RolledBack,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Journal {
    pub schema_version: u32,
    pub xampp_root: PathBuf,
    pub operation_id: String,
    pub from_version: String,
    pub to_version: String,
    pub step: Step,
    pub old_files: FileInventory,
    pub new_files: FileInventory,
    pub started_at: chrono::DateTime<chrono::Utc>,
    pub message: Option<String>,
    /// After a rollback or recovery: whether the restored phpMyAdmin was
    /// checked over HTTP. `Some(false)`: files are back, health unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_health_verified: Option<bool>,
}
impl Journal {
    pub fn previous_dir(&self) -> PathBuf {
        self.xampp_root.join(format!(
            "phpMyAdmin-previous-{}-{}",
            self.from_version, self.operation_id
        ))
    }
    pub fn incoming_dir(&self) -> PathBuf {
        self.xampp_root.join(format!(
            "phpMyAdmin-incoming-{}-{}",
            self.to_version, self.operation_id
        ))
    }
    pub fn failed_dir(&self) -> PathBuf {
        self.xampp_root.join(format!(
            "phpMyAdmin-failed-{}-{}",
            self.to_version, self.operation_id
        ))
    }
    fn save(&self, work: &Path) -> Result<()> {
        crate::component_swap::save_journal(&journal_path(work), self)
    }
    fn set(&mut self, work: &Path, step: Step) -> Result<()> {
        self.step = step;
        self.save(work)
    }
    fn validate(&self, root: &Path) -> Result<()> {
        super::artifact::archive_name(&self.from_version)?;
        super::artifact::archive_name(&self.to_version)?;
        if self.schema_version != 1
            || self.operation_id.len() != 32
            || !self.operation_id.bytes().all(|c| c.is_ascii_hexdigit())
            || crate::safety_io::normalized(&self.xampp_root)?
                != crate::safety_io::normalized(root)?
            || self.old_files.schema_version != 1
            || self.new_files.schema_version != 1
            || self.old_files.files.is_empty()
            || self.new_files.files.is_empty()
        {
            return Err(blocked("the phpMyAdmin journal is invalid or belongs to another install; manual recovery is required"));
        }
        for path in [self.previous_dir(), self.incoming_dir(), self.failed_dir()] {
            reject_reparse(&path)?;
            if crate::safety_io::normalized(&path)?.parent()
                != Some(crate::safety_io::normalized(root)?.as_path())
            {
                return Err(blocked(
                    "a phpMyAdmin recovery path leaves the installation; manual review is required",
                ));
            }
        }
        reject_reparse(&root.join("phpMyAdmin"))?;
        Ok(())
    }
}
pub struct SwitchOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub version: &'a str,
    pub typed_path: &'a str,
    pub allow_production_writes: bool,
    pub auto_rollback: bool,
    pub password: Option<&'a str>,
}
#[derive(Serialize)]
pub struct SwitchReport {
    pub outcome: String,
    pub reason: Option<String>,
    pub journal: Journal,
    pub previous_dir: PathBuf,
    pub failed_dir: Option<PathBuf>,
}
#[derive(Serialize)]
pub struct Status {
    pub xampp_root: PathBuf,
    pub installed_version: Option<String>,
    pub journal: Option<Journal>,
    pub ready_versions: Vec<String>,
    pub ready_warnings: Vec<String>,
    /// Validated versions that can no longer be switched to, and why (e.g.
    /// Apache/PHP changed since validation). Never-validated pins aren't
    /// listed: needing validation is their normal state.
    pub not_ready: Vec<NotReady>,
    pub previous_dir: Option<PathBuf>,
    pub failed_dir: Option<PathBuf>,
    pub error: Option<String>,
}
#[derive(Serialize)]
pub struct NotReady {
    pub version: String,
    pub reason: String,
}
#[derive(Serialize)]
pub struct FinalizeReport {
    pub deleted: Vec<PathBuf>,
    pub kept: Vec<PathBuf>,
    pub journal_archived_to: PathBuf,
}
fn blocked(s: &str) -> MigrateError {
    MigrateError::GateBlocked(s.into())
}
pub fn journal_path(work: &Path) -> PathBuf {
    work.join(JOURNAL)
}
pub fn load_journal(work: &Path) -> Result<Option<Journal>> {
    match std::fs::read(journal_path(work)) {
        Ok(b) => serde_json::from_slice(&b).map(Some).map_err(|_| {
            blocked("the phpMyAdmin recovery journal is unreadable; do not start another update")
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
pub(crate) fn authorize(root: &Path, typed: &str, allow: bool) -> Result<()> {
    crate::component_swap::confirm_typed_root(typed, root)?;
    if !allow && crate::php_update::test_instance::is_test_instance(root) {
        crate::php_update::test_instance::require_genuine(root)?;
    } else if !allow {
        return Err(blocked("changing real phpMyAdmin requires explicit production-write authorization (CLI: --approve and XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1, cutover wizard authorization, or typing the production folder when switching, elevated)"));
    }
    Ok(())
}

#[derive(Clone)]
struct Health {
    http: Vec<crate::health::HttpProbe>,
}
trait Monitor {
    fn capture(&self, root: &Path, work: &Path, version: &str) -> Result<Health>;
    fn before_rename(&self, _: &Path) -> Result<()> {
        Ok(())
    }
    /// Bytes free on the drive holding `path` (`None`: unknown).
    fn free_space(&self, path: &Path) -> Option<u64> {
        crate::disk::free_space(path)
    }
}
/// Room the install's drive keeps beyond the incoming copy itself, so the
/// copy can't fill a volume that Apache, MariaDB and the journal share.
const INCOMING_SPACE_MARGIN: u64 = 256 << 20;
struct RealMonitor<'a> {
    password: Option<&'a str>,
    runtime: Option<&'a std::collections::BTreeMap<PathBuf, String>>,
}
impl Monitor for RealMonitor<'_> {
    fn before_rename(&self, root: &Path) -> Result<()> {
        if let Some(expected) = self.runtime {
            if validate::runtime_fingerprint(root)? != *expected {
                return Err(blocked(
                    "Apache/PHP changed while copying; validate again before switching",
                ));
            }
        }
        Ok(())
    }
    fn capture(&self, root: &Path, work: &Path, version: &str) -> Result<Health> {
        let targets = crate::health::health_targets(root, work)?;
        if inventory::installed_version(root).as_deref() != Some(version) {
            return Err(blocked(
                "the live phpMyAdmin version is not the expected release",
            ));
        }
        let config = super::config::Config::parse(&std::fs::read_to_string(
            root.join("phpMyAdmin/config.inc.php"),
        )?)
        .map_err(|e| blocked(&e.to_string()))?;
        let endpoints = crate::production_endpoints::parse_apache_listen_endpoints(root);
        let port = endpoints
            .iter()
            .find(|e| e.port == 80)
            .or_else(|| endpoints.first())
            .ok_or_else(|| blocked("could not determine Apache's local HTTP endpoint"))?
            .port;
        let base = reqwest::Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        login::probe(
            &base,
            self.password,
            config.text(true, "auth_type").unwrap_or("cookie") == "config",
            Some(version),
        )?;
        let http = crate::health::probe_http(&targets);
        Ok(Health { http })
    }
}

/// Why the pre-switch check of the current phpMyAdmin failed, with the
/// setups the update can't verify (L contract: refused before any change).
fn unsupported_endpoint(e: &MigrateError) -> MigrateError {
    blocked(&format!(
        "the current phpMyAdmin couldn't be checked over Apache's local HTTP port before the switch ({e}). The \
         update logs in at http://127.0.0.1:<Apache's HTTP port>/phpmyadmin/ and can't verify setups where Apache \
         listens only on another address or only on HTTPS, HTTP redirects to HTTPS, PmaAbsoluteUri points \
         elsewhere, or login needs two-factor authentication. Nothing was changed"
    ))
}

/// Whether root can log in to the new cookie-login phpMyAdmin with the
/// password given: phpMyAdmin refuses an empty one unless AllowNoPassword is
/// set, and a wrong one would otherwise surface only as failed logins after
/// the swap, then a rollback.
fn cookie_login_ready(
    password: Option<&str>,
    allow_empty: bool,
    login: impl FnOnce(Option<&str>) -> Result<()>,
) -> Result<()> {
    let password = password.filter(|p| !p.is_empty());
    if password.is_none() && !allow_empty {
        return Err(blocked(
            "the new phpMyAdmin uses cookie login, which refuses an empty password. Enter MariaDB's root password \
             (set one first if root has none); nothing was changed",
        ));
    }
    login(password).map_err(|e| {
        blocked(&format!(
            "MariaDB didn't accept root with the password you entered ({e}). The new phpMyAdmin uses cookie login with \
             that password, so check it and try again; nothing was changed"
        ))
    })
}

pub fn switch(options: SwitchOptions<'_>) -> Result<SwitchReport> {
    if let Some(secret) = options.password {
        crate::diagnostics::register_secrets(&[secret.to_owned()]);
    }
    let root = crate::php_update::inventory::resolve_xampp_root(options.xampp_root)?;
    crate::safety_io::separate(&root, options.work_root)?;
    crate::safety_io::require_supported_paths(&root, options.work_root)?;
    authorize(&root, options.typed_path, options.allow_production_writes)?;
    let _root = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(options.work_root)?;
    crate::component_swap::ensure_no_other_update(
        options.work_root,
        crate::component_swap::Component::PhpMyAdmin,
    )?;
    crate::component_swap::ensure_no_full_upgrade_open(options.work_root)?;
    crate::install_registry::claim(
        &root,
        options.work_root,
        crate::install_registry::Scope::Upgrade,
    )?;
    if load_journal(options.work_root)?.is_some() {
        return Err(blocked(
            "finalize or recover the existing phpMyAdmin update first",
        ));
    }
    if !crate::component_swap::previous_dirs(&root, "phpMyAdmin-previous-")?.is_empty()
        || !crate::component_swap::previous_dirs(&root, "phpMyAdmin-incoming-")?.is_empty()
    {
        return Err(blocked("previous/incoming phpMyAdmin folders already exist; recover or relocate the retained copy before another switch"));
    }
    let (marker, evidence) = validate::verify(&root, options.work_root, options.version)?;
    if evidence.login_checked
        && super::config::Config::parse(&std::fs::read_to_string(
            marker.prepared_dir.join("config.inc.php"),
        )?)
        .map_err(|e| blocked(&e.to_string()))?
        .text(true, "auth_type")
        .unwrap_or("cookie")
            == "cookie"
        && options.password.is_none()
    {
        return Err(blocked(
            "supply the password again so the switch can repeat the validated cookie-login probe",
        ));
    }
    // The current phpMyAdmin logs in by itself (config auth), so the
    // pre-swap check never tries the password the new cookie login needs.
    // Try it against MariaDB now, before anything changes (PMA F5).
    let auth_type = |path: &Path| -> Result<(String, bool)> {
        let config = super::config::Config::parse(&std::fs::read_to_string(path)?)
            .map_err(|e| blocked(&e.to_string()))?;
        Ok((
            config
                .text(true, "auth_type")
                .unwrap_or("cookie")
                .to_owned(),
            config.boolean(true, "AllowNoPassword").unwrap_or(false),
        ))
    };
    let (live_auth, _) = auth_type(&root.join("phpMyAdmin/config.inc.php"))?;
    let (new_auth, allow_empty) = auth_type(&marker.prepared_dir.join("config.inc.php"))?;
    if live_auth == "config" && new_auth == "cookie" {
        cookie_login_ready(options.password, allow_empty, |password| {
            crate::mariadb_update::switch::sql(
                &root,
                "mysql.exe",
                password,
                &["-N", "-e", "SELECT 1"],
            )
            .map(|_| ())
        })?;
    }
    let storage = storage::check(storage::StorageOptions {
        xampp_root: Some(&root),
        work_root: options.work_root,
        version: options.version,
        root_password: options.password,
    })?;
    if !storage.storage_passed {
        return Err(blocked(
            "storage permissions/tables changed; validate again",
        ));
    }
    if !inventory::inspect(&root, Some(&marker.website_php))?.configuration_supported {
        return Err(blocked(
            "Apache alias/configuration changed; check and validate again",
        ));
    }
    let monitor = RealMonitor {
        password: options.password,
        runtime: Some(&evidence.runtime),
    };
    execute(
        &root,
        options.work_root,
        &marker,
        options.auto_rollback,
        &monitor,
    )
}

fn execute(
    root: &Path,
    work: &Path,
    marker: &prepare::PreparedMarker,
    auto_rollback: bool,
    monitor: &dyn Monitor,
) -> Result<SwitchReport> {
    marker.verify_files_and_source()?;
    crate::jobs::report_progress("Checking phpMyAdmin and website health before switching");
    // The same check the new version must pass after the swap, run on the
    // current one first: a setup it can't check refuses here, unchanged.
    let baseline = monitor
        .capture(root, work, &marker.from_version)
        .map_err(|e| unsupported_endpoint(&e))?;
    let needed =
        crate::disk::checked_dir_size(&marker.prepared_dir)?.saturating_add(INCOMING_SPACE_MARGIN);
    crate::disk::check_free_space(
        monitor.free_space(root),
        needed,
        "the incoming phpMyAdmin copy",
    )?;
    let mut journal = Journal {
        schema_version: 1,
        xampp_root: root.to_owned(),
        operation_id: format!("{:032x}", rand::random::<u128>()),
        from_version: marker.from_version.clone(),
        to_version: marker.target_version.clone(),
        step: Step::Copying,
        old_files: marker.source_files.clone(),
        new_files: persistent_expected(&marker.prepared_files),
        started_at: chrono::Utc::now(),
        message: None,
        restored_health_verified: None,
    };
    journal.validate(root)?;
    journal.save(work)?; // Intent owns the otherwise unrecognizable partial copy.
    let result = (|| {
        crate::jobs::report_progress("Copying and verifying incoming phpMyAdmin files");
        crate::component_swap::copy_verified(
            &marker.prepared_dir,
            &journal.incoming_dir(),
            &marker.prepared_files,
        )?;
        journal.set(work, Step::IncomingReady)?;
        marker.verify_files_and_source()?;
        monitor.before_rename(root)?;
        crate::jobs::check_cancelled()?; // Last cancellation point.
        crate::jobs::uncancellable(|| {
            crate::jobs::report_progress(
                "Switching phpMyAdmin folders; cancellation is now disabled",
            );
            journal.set(work, Step::OldMovePending)?;
            rename(&root.join("phpMyAdmin"), &journal.previous_dir())?;
            journal.set(work, Step::OldMovedAside)?;
            rename(&journal.incoming_dir(), &root.join("phpMyAdmin"))?;
            journal.set(work, Step::NewInPlace)?;
            crate::jobs::report_progress("Checking the new phpMyAdmin and website health");
            let mut last = None;
            // Opcache's normal timestamp revalidation may take a few seconds.
            for _ in 0..4 {
                match monitor.capture(root, work, &marker.target_version) {
                    Ok(after)
                        if crate::health::regressions_http_probes(&baseline.http, &after.http)
                            .is_empty() =>
                    {
                        last = None;
                        break;
                    }
                    Ok(_) => {
                        last = Some(blocked(
                            "website HTTP health regressed after the phpMyAdmin switch",
                        ))
                    }
                    Err(e) => last = Some(e),
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            if let Some(e) = last {
                return Err(e);
            }
            journal.set(work, Step::Switched)
        })
    })();
    let (outcome, reason) = match result {
        Ok(()) => ("switched", None),
        Err(e) => {
            // Messages are library-generated summaries; no HTML/SQL/secret values.
            let reason = if !matches!(e, MigrateError::Cancelled)
                && matches!(journal.step, Step::NewInPlace | Step::Switched)
            {
                crate::failure_logs::append(
                    &e.to_string(),
                    root,
                    &[
                        crate::failure_logs::Server::Apache,
                        crate::failure_logs::Server::Php,
                    ],
                )
            } else {
                crate::diagnostics::sanitize(&e.to_string())
            };
            journal.message = Some(reason.clone());
            // Never let a failed message write prevent filesystem recovery.
            let _ = journal.save(work);
            if auto_rollback
                || matches!(
                    journal.step,
                    Step::Copying
                        | Step::IncomingReady
                        | Step::OldMovePending
                        | Step::OldMovedAside
                )
            {
                match crate::jobs::uncancellable(|| restore(&mut journal, work)) {
                    Ok(()) => {
                        let reason = if monitor.capture(root, work, &journal.from_version).is_err()
                        {
                            format!("{reason}; old files were restored, but their HTTP/login health could not be verified. Check Apache before using phpMyAdmin.")
                        } else {
                            reason
                        };
                        ("rolled_back", Some(reason))
                    }
                    Err(restore_error) => {
                        let reason = restore_failed_reason(&reason, &restore_error);
                        journal.message = Some(reason.clone());
                        let _ = journal.save(work);
                        ("needs_recovery", Some(reason))
                    }
                }
            } else {
                ("needs_recovery", Some(reason))
            }
        }
    };
    Ok(SwitchReport {
        outcome: outcome.into(),
        reason,
        previous_dir: journal.previous_dir(),
        failed_dir: journal.failed_dir().exists().then(|| journal.failed_dir()),
        journal,
    })
}
fn rename(from: &Path, to: &Path) -> Result<()> {
    crate::component_swap::rename_with_retry(from, to, Duration::from_secs(10))
}
fn persistent_expected(files: &FileInventory) -> FileInventory {
    let mut files = files.clone();
    files.files.retain(|f| {
        f.path
            .components()
            .next()
            .is_none_or(|c| !c.as_os_str().eq_ignore_ascii_case("tmp"))
    });
    files
}
fn matches_inventory(expected: &FileInventory, path: &Path) -> Result<()> {
    let actual = prepare::persistent_inventory(path)?;
    if serde_json::to_vec(&actual.files)? != serde_json::to_vec(&expected.files)? {
        return Err(blocked(
            "phpMyAdmin recovery files changed or are incomplete; manual review is required",
        ));
    }
    Ok(())
}
/// Keep why putting the old files back failed: it decides what the person
/// does next (an access-denied error means relaunching as administrator).
fn restore_failed_reason(reason: &str, restore_error: &MigrateError) -> String {
    let denied = restore_error.to_string().to_ascii_lowercase();
    let hint = if denied.contains("access is denied")
        || denied.contains("os error 5")
        || denied.contains("permission denied")
    {
        " Relaunch XAMPP Toolbox as administrator, then"
    } else {
        " Close any program using the phpMyAdmin folder, then"
    };
    format!(
        "{reason}; putting the old phpMyAdmin back failed: {restore_error}.{hint} run Recover before changing any folders"
    )
}

fn restore(journal: &mut Journal, work: &Path) -> Result<()> {
    let root = journal.xampp_root.clone();
    journal.validate(&root)?;
    let live = root.join("phpMyAdmin");
    let previous = journal.previous_dir();
    let failed = journal.failed_dir();
    // A finalize that crashed after setting the old folder aside leaves it
    // under a deleting-* name; put it back so it can be restored.
    crate::component_swap::restore_set_aside(&previous)?;
    // An incoming copy that never replaced anything goes first: when the
    // drive is full (the copy itself may have filled it), the journal write
    // below can't succeed until that space is back.
    if matches!(journal.step, Step::Copying | Step::IncomingReady)
        && !previous.exists()
        && !failed.exists()
        && journal.incoming_dir().exists()
    {
        remove_owned_tree(&root, &journal.incoming_dir())?;
    }
    journal.set(work, Step::RollingBack)?;
    if previous.exists() {
        matches_inventory(&journal.old_files, &previous)?;
        if live.exists() {
            if failed.exists()
                || inventory::installed_version(&root).as_deref() != Some(&journal.to_version)
            {
                return Err(blocked(
                    "ambiguous live/failed phpMyAdmin folders; manual recovery is required",
                ));
            }
            rename(&live, &failed)?;
        }
        rename(&previous, &live)?;
    }
    // Handles crashes after either rename, including a completed restore whose
    // journal write never reached disk. Never infer recovery from the step alone.
    if let Err(e) = matches_inventory(&journal.old_files, &live) {
        // With no previous or failed copy, the live folder was never moved:
        // it is the operator's own old install, edited while the new one was
        // being copied. Keep it as it is and say so, instead of wedging the
        // journal on every Recover. Anything else still needs a person.
        let never_moved = !previous.exists()
            && !failed.exists()
            && inventory::installed_version(&root).as_deref()
                == Some(journal.from_version.as_str());
        if !never_moved {
            return Err(e);
        }
        journal.message = Some(
            "phpMyAdmin's live folder changed while the update was being prepared to switch; it was never replaced \
             and was kept as it is now"
                .into(),
        );
    }
    if journal.incoming_dir().exists() {
        remove_owned_tree(&root, &journal.incoming_dir())?;
    }
    journal.set(work, Step::RolledBack)
}
fn remove_owned_tree(root: &Path, path: &Path) -> Result<()> {
    check_owned_tree(root, path)?;
    std::fs::remove_dir_all(path)?;
    Ok(())
}
/// Only a real folder directly inside XAMPP, with no links in it, may be deleted.
fn check_owned_tree(root: &Path, path: &Path) -> Result<()> {
    reject_reparse(path)?;
    if crate::safety_io::normalized(path)?.parent()
        != Some(crate::safety_io::normalized(root)?.as_path())
    {
        return Err(blocked(
            "refusing to delete a recovery folder outside XAMPP",
        ));
    }
    // The walk refuses reparse points before recursive deletion.
    FileInventory::capture(path)?;
    Ok(())
}
fn reject_reparse(path: &Path) -> Result<()> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let mut linked = metadata.file_type().is_symlink();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        linked |= metadata.file_attributes() & 0x400 != 0;
    }
    if linked {
        return Err(blocked(
            "a live/recovery phpMyAdmin folder is a reparse point; manual review is required",
        ));
    }
    Ok(())
}

pub fn rollback(root: &Path, work: &Path, typed: &str, allow: bool) -> Result<Journal> {
    crate::safety_io::separate(root, work)?;
    authorize(root, typed, allow)?;
    let _root = crate::safety_io::operation_lock(root)?;
    let _work = crate::safety_io::operation_lock(work)?;
    crate::component_swap::ensure_no_other_update(
        work,
        crate::component_swap::Component::PhpMyAdmin,
    )?;
    let mut journal = load_journal(work)?
        .ok_or_else(|| blocked("there is no phpMyAdmin update to recover/roll back"))?;
    journal.validate(root)?;
    crate::jobs::uncancellable(|| restore(&mut journal, work))?;
    let verified = (RealMonitor {
        password: None,
        runtime: None,
    })
    .capture(root, work, &journal.from_version)
    .is_ok();
    journal.restored_health_verified = Some(verified);
    if !verified {
        journal.message = Some(crate::failure_logs::append("Previous files were restored, but HTTP health could not be verified. Check Apache and phpMyAdmin before use.", root, &[crate::failure_logs::Server::Apache, crate::failure_logs::Server::Php]));
    }
    journal.save(work)?;
    Ok(journal)
}

pub fn finalize(
    root: &Path,
    work: &Path,
    typed: &str,
    allow: bool,
    delete_old: bool,
) -> Result<FinalizeReport> {
    crate::safety_io::separate(root, work)?;
    if delete_old {
        authorize(root, typed, allow)?;
    }
    let _root = crate::safety_io::operation_lock(root)?;
    let _work = crate::safety_io::operation_lock(work)?;
    crate::component_swap::ensure_no_other_update(
        work,
        crate::component_swap::Component::PhpMyAdmin,
    )?;
    let journal =
        load_journal(work)?.ok_or_else(|| blocked("there is no phpMyAdmin update to finalize"))?;
    journal.validate(root)?;
    let expected = match journal.step {
        Step::Switched => &journal.to_version,
        Step::RolledBack => &journal.from_version,
        _ => {
            return Err(blocked(
                "recover/roll back the unfinished phpMyAdmin switch before finalizing",
            ))
        }
    };
    if inventory::installed_version(root).as_deref() != Some(expected) {
        return Err(blocked(
            "live phpMyAdmin does not match the finished journal; recover before finalizing",
        ));
    }
    let old = if journal.step == Step::Switched {
        journal.previous_dir()
    } else {
        journal.failed_dir()
    };
    let archived = super::artifact::work_path(
        work,
        &format!("reports/phpmyadmin-update-{}.json", journal.operation_id),
    )?;
    crate::component_swap::save_journal(&archived, &journal)?;
    let mut report = FinalizeReport {
        deleted: vec![],
        kept: vec![],
        journal_archived_to: archived,
    };
    crate::jobs::uncancellable(|| -> Result<()> {
        let mut set_aside = None;
        if old.exists() {
            if delete_old {
                check_owned_tree(root, &old)?;
                ensure_tmp_holds_only_cache(&old)?;
                set_aside = Some(crate::component_swap::set_aside_for_deletion(&old)?);
                report.deleted.push(old);
            } else {
                report.kept.push(old);
            }
        }
        crate::component_swap::close_then_delete(set_aside, || {
            crate::component_swap::remove_file_with_retry(
                &journal_path(work),
                crate::component_swap::JOURNAL_CLOSE_TIMEOUT,
            )
        })
    })?;
    Ok(report)
}

/// The retained copy's `tmp` may hold only phpMyAdmin's own Twig cache. Any
/// other file there (an export saved to a SaveDir under tmp, an upload) is
/// the operator's, and deleting the copy would lose it. An unreadable
/// folder refuses too.
fn ensure_tmp_holds_only_cache(old: &Path) -> Result<()> {
    let tmp = old.join("tmp");
    if !tmp.is_dir() {
        return Ok(());
    }
    let mut found = Vec::new();
    let walker = walkdir::WalkDir::new(&tmp)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| {
            !(e.depth() == 1
                && e.file_type().is_dir()
                && e.file_name().eq_ignore_ascii_case("twig"))
        });
    for entry in walker {
        let entry = entry.map_err(|e| {
            blocked(&format!(
                "couldn't check {} for your files ({e}); nothing was deleted",
                tmp.display()
            ))
        })?;
        if !entry.file_type().is_dir()
            && !matches!(
                entry
                    .file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .as_str(),
                ".htaccess" | "index.html"
            )
        {
            found.push(
                entry
                    .path()
                    .strip_prefix(old)
                    .unwrap_or(entry.path())
                    .display()
                    .to_string(),
            );
            if found.len() == 5 {
                break;
            }
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    Err(blocked(&format!(
        "the previous phpMyAdmin's tmp folder holds files that aren't its cache ({}{}). Move what you need out of {}, \
         or finalize without deleting the previous copy; nothing was deleted",
        found.join(", "),
        if found.len() == 5 { ", ..." } else { "" },
        tmp.display()
    )))
}

pub fn status(root: Option<&Path>, work: &Path) -> Result<Status> {
    let root = crate::php_update::inventory::resolve_xampp_root(root)?;
    let mut result = Status {
        installed_version: inventory::installed_version(&root),
        xampp_root: root.clone(),
        journal: None,
        ready_versions: vec![],
        ready_warnings: vec![],
        not_ready: vec![],
        previous_dir: None,
        failed_dir: None,
        error: None,
    };
    match load_journal(work) {
        Ok(Some(j)) => {
            j.validate(&root)?;
            result.previous_dir = j.previous_dir().exists().then(|| j.previous_dir());
            result.failed_dir = j.failed_dir().exists().then(|| j.failed_dir());
            result.journal = Some(j);
        }
        Ok(None) => (),
        Err(e) => result.error = Some(e.to_string()),
    }
    if result.journal.is_none() && result.error.is_none() {
        for pin in super::artifact::load_pins(work)? {
            let version = pin.release.version;
            match validate::verify(&root, work, &version) {
                Ok((_, evidence)) => {
                    result.ready_warnings.extend(evidence.warnings);
                    result.ready_versions.push(version);
                }
                Err(e) if validate::evidence_path(work, &version).is_ok_and(|p| p.exists()) => {
                    let reason = match e {
                        MigrateError::GateBlocked(reason) => reason,
                        other => other.to_string(),
                    };
                    result.not_ready.push(NotReady { version, reason });
                }
                Err(_) => {}
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
#[path = "switch_tests.rs"]
mod tests;
