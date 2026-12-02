//! Shared mechanics only. Each component retains its own journal steps,
//! service handling, health checks and rollback policy.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{MigrateError, Result};
use crate::file_inventory::FileInventory;

/// Resolve the recorded install during recovery, including a half-finished swap.
pub fn recovery_root(root: Option<&Path>, work: &Path, component: Component) -> Result<PathBuf> {
    let (recorded, copies, live) = match component {
        Component::Php => {
            let j = crate::php_update::switch::load_journal(work)?
                .filter(|j| j.is_open())
                .ok_or_else(|| MigrateError::GateBlocked("no open PHP recovery journal".into()))?;
            (
                j.xampp_root,
                vec![
                    j.previous_dir,
                    j.incoming_dir,
                    j.failed_dir.unwrap_or_default(),
                ],
                "php",
            )
        }
        Component::MariaDb => {
            let j = crate::mariadb_update::switch::load_journal(work)?
                .filter(|j| j.is_open())
                .ok_or_else(|| {
                    MigrateError::GateBlocked("no open MariaDB recovery journal".into())
                })?;
            (
                j.xampp_root,
                vec![
                    j.previous_dir,
                    j.incoming_dir,
                    j.failed_dir.unwrap_or_default(),
                ],
                "mysql",
            )
        }
        Component::Tomcat => {
            let j = crate::tomcat_update::switch::load_journal(work)?
                .filter(|j| j.is_open())
                .ok_or_else(|| {
                    MigrateError::GateBlocked("no open Tomcat recovery journal".into())
                })?;
            (
                j.xampp_root,
                vec![
                    j.previous_dir,
                    j.incoming_dir,
                    j.failed_dir.unwrap_or_default(),
                ],
                "tomcat",
            )
        }
        _ => {
            return Err(MigrateError::GateBlocked(
                "unsupported recovery component".into(),
            ))
        }
    };
    let root = std::path::absolute(root.unwrap_or(&recorded))?;
    if crate::safety_io::normalized(&root)? != crate::safety_io::normalized(&recorded)? {
        return Err(MigrateError::GateBlocked(
            "recovery journal belongs to a different XAMPP folder".into(),
        ));
    }
    // Kept PHP switches retain both sides inside php-versions. load_journal
    // validates those paths against the exact recorded version names.
    let kept_php_copy = component == Component::Php
        && crate::php_update::switch::load_journal(work)?
            .is_some_and(|j| j.kept && (j.previous_dir.is_dir() || j.incoming_dir.is_dir()));
    if !root.join("apache").is_dir()
        || !root.join("htdocs").is_dir()
        || !(root.join(live).is_dir()
            || kept_php_copy
            || copies.iter().any(|p| {
                p.is_dir()
                    && p.parent().is_some_and(|parent| {
                        crate::safety_io::normalized(parent).ok()
                            == crate::safety_io::normalized(&root).ok()
                    })
            }))
    {
        return Err(MigrateError::InstallNotFound(root.display().to_string()));
    }
    Ok(root)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Component {
    Php,
    PhpMyAdmin,
    MariaDb,
    Tomcat,
    /// Mailpit's set up, switch back and remove (one journal).
    Mailpit,
    StorageRepair,
    TablespaceRepair,
}

impl Component {
    pub fn journal_files(self) -> Vec<&'static str> {
        let mut files = vec![self.journal_file()];
        if self == Self::Php {
            files.push(crate::php_update::settings_apply::JOURNAL_FILE);
        }
        files
    }

    pub fn is_closed_journal(self, file: &str, step: &str) -> bool {
        if file == crate::php_update::settings_apply::JOURNAL_FILE {
            matches!(step, "verified" | "rolled_back")
        } else {
            self.is_closed(step)
        }
    }

    pub fn journal_file(self) -> &'static str {
        match self {
            Self::Php => "php-update-journal.json",
            Self::PhpMyAdmin => "phpmyadmin-update-journal.json",
            Self::MariaDb => "mariadb-update-journal.json",
            Self::Tomcat => crate::tomcat_update::switch::JOURNAL_FILE,
            Self::Mailpit => crate::mailpit_update::journal::JOURNAL_FILE,
            Self::StorageRepair => crate::phpmyadmin_update::storage_repair::JOURNAL,
            Self::TablespaceRepair => crate::mariadb_update::tablespaces::JOURNAL_FILE,
        }
    }

    pub fn all() -> [Component; 7] {
        [
            Component::Php,
            Component::PhpMyAdmin,
            Component::MariaDb,
            Component::Tomcat,
            Component::Mailpit,
            Component::StorageRepair,
            Component::TablespaceRepair,
        ]
    }

    /// Whether a journal at `step` no longer needs finalizing or recovery.
    pub fn is_closed(self, step: &str) -> bool {
        match self {
            Component::StorageRepair => step == "complete" || step == "abandoned",
            Component::TablespaceRepair => step == "complete",
            Component::Mailpit => step == "done" || step == "rolled_back",
            _ => step == "rolled_back",
        }
    }
}

/// One unfinished recovery record in a work folder.
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct OpenRecord {
    pub what: String,
    pub file: String,
    /// Its step, or why it can't be read.
    pub detail: String,
}

/// Every unfinished recovery record in `work`, found from the work folder
/// alone: no XAMPP folder is needed, so a cleared, unreadable or changed
/// settings file can't hide an interrupted change at launch. An unreadable
/// record is listed, never skipped. Reads only.
pub fn open_records(work: &Path) -> Vec<OpenRecord> {
    let mut out = Vec::new();
    for component in Component::all() {
        let what = match component {
            Component::Php => "PHP update",
            Component::PhpMyAdmin => "phpMyAdmin update",
            Component::MariaDb => "MariaDB update",
            Component::Tomcat => "Tomcat update",
            Component::Mailpit => "Mailpit change",
            Component::StorageRepair => "phpMyAdmin storage repair",
            Component::TablespaceRepair => "MariaDB tablespace repair",
        };
        for file in component.journal_files() {
            let detail = match std::fs::read(work.join(file)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => Some(format!("can't be read: {e}")),
                Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes)
                    .ok()
                    .and_then(|v| v.get("step").and_then(|s| s.as_str()).map(str::to_owned))
                {
                    None => Some("damaged".into()),
                    Some(step) if component.is_closed_journal(file, &step) => None,
                    Some(step) => Some(step),
                },
            };
            if let Some(detail) = detail {
                out.push(OpenRecord {
                    what: if file == crate::php_update::settings_apply::JOURNAL_FILE {
                        "PHP settings change".into()
                    } else {
                        what.into()
                    },
                    file: file.into(),
                    detail,
                });
            }
        }
    }
    out.extend(crate::component_power::open_records(work));
    if crate::local_config::pending(work) {
        out.push(OpenRecord {
            what: "Local HTTPS or Local domains change".into(),
            file: "local-config-pending.json".into(),
            detail: "interrupted".into(),
        });
    }
    match open_full_upgrade(work) {
        Ok(None) => {}
        Ok(Some(open)) => out.push(OpenRecord {
            what: "full upgrade".into(),
            file: "autopilot-run.json / cutover-wizard-session.json".into(),
            detail: match open {
                OpenUpgrade::Automatic(root) | OpenUpgrade::Wizard(root) => {
                    format!("open for {}", root.display())
                }
            },
        }),
        Err(e) => out.push(OpenRecord {
            what: "full upgrade".into(),
            file: "autopilot-run.json / cutover-wizard-session.json".into(),
            detail: format!("can't be read: {e}"),
        }),
    }
    out
}

/// Call while holding both operation locks. Invalid journals block rather
/// than disappear; another mode must not overwrite recovery evidence.
pub fn ensure_no_other_update(work: &Path, component: Component) -> Result<()> {
    crate::local_config::ensure_no_pending(work)?;
    ensure_no_open_journal(work, Some(component), false)
}

/// The full upgrade's check: any open component journal blocks it. Its
/// rollback would put the old tree's files back under that journal, and the
/// journal's rollback would put its backups over the new tree.
pub fn ensure_no_component_update_open(work: &Path) -> Result<()> {
    crate::local_config::ensure_no_pending(work)?;
    ensure_no_open_journal(work, None, false)
}

pub(crate) fn ensure_php_settings_recovery_may_start(work: &Path) -> Result<()> {
    crate::local_config::ensure_no_pending(work)?;
    ensure_no_open_journal(work, None, true)
}

fn ensure_no_open_journal(
    work: &Path,
    component: Option<Component>,
    recovering_settings: bool,
) -> Result<()> {
    for other in Component::all() {
        for file in other.journal_files() {
            if recovering_settings && file == crate::php_update::settings_apply::JOURNAL_FILE {
                continue;
            }
            let path = work.join(file);
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| {
                MigrateError::GateBlocked(format!(
                    "{} is unreadable; recover that update first",
                    file
                ))
            })?;
            let step = value.get("step").and_then(|v| v.as_str()).ok_or_else(|| {
                MigrateError::GateBlocked(format!("{} has no recovery step", file))
            })?;
            if (Some(other) != component || file == crate::php_update::settings_apply::JOURNAL_FILE)
                && !other.is_closed_journal(file, step)
            {
                return Err(MigrateError::GateBlocked(format!(
                    "{} is still open; finalize or recover that component first",
                    file
                )));
            }
        }
    }
    Ok(())
}

/// A component switch's check: refuses while the full upgrade has swapped
/// production and the swap isn't accepted yet, since rolling that back would
/// put the old tree, configs included, back over the component change.
pub fn ensure_no_full_upgrade_open(work: &Path) -> Result<()> {
    ensure_no_full_upgrade_open_for(work, "updating a single component")
}

/// `ensure_no_full_upgrade_open` for other changes to the install (Local
/// HTTPS, Local domains, tablespace repair): a full-upgrade rollback would
/// silently undo them. `action` completes "... before <action>".
pub fn ensure_no_full_upgrade_open_for(work: &Path, action: &str) -> Result<()> {
    match open_full_upgrade(work)? {
        Some(OpenUpgrade::Automatic(_)) => Err(MigrateError::GateBlocked(format!(
            "the full upgrade isn't finished; finish it on its last page, or roll it back, before \
             {action}"
        ))),
        Some(OpenUpgrade::Wizard(_)) => Err(MigrateError::GateBlocked(format!(
            "the cutover wizard has swapped production but isn't complete; complete it, or roll \
             production back, before {action}"
        ))),
        None => Ok(()),
    }
}

/// A full upgrade in a work folder that has changed its install (named
/// here) and isn't finished.
pub enum OpenUpgrade {
    Automatic(PathBuf),
    Wizard(PathBuf),
}

pub fn open_full_upgrade(work: &Path) -> Result<Option<OpenUpgrade>> {
    use crate::autopilot::CutoverState;
    if let Some(run) = crate::autopilot::load_run(work)? {
        if let Some(c) = run.cutover.as_ref().filter(|c| !c.rehearsal) {
            let open = match c.state {
                CutoverState::Running
                | CutoverState::NeedsRollback
                | CutoverState::Interrupted
                | CutoverState::SiteRegressions => true,
                CutoverState::Completed => {
                    c.finalized_at.is_none()
                        || !crate::cutover_wizard::load_session(work).is_some_and(|s| {
                            s.production_root == run.inputs.production_root
                                && s.rollback_root == run.inputs.rollback_root
                                && s.accepted_at.is_some()
                        })
                }
                CutoverState::Failed | CutoverState::Cancelled | CutoverState::RolledBack => false,
            };
            if open {
                return Ok(Some(OpenUpgrade::Automatic(
                    run.inputs.production_root.clone(),
                )));
            }
        }
    }
    if let Some(session) = crate::cutover_wizard::checked_session(work)? {
        if crate::cutover_wizard::recovery_pending(&session)? {
            return Ok(Some(OpenUpgrade::Wizard(session.production_root)));
        }
    }
    Ok(None)
}

/// Preserve the closed history before replacing the active file. Caller owns
/// the work-folder lock and has already excluded pending recovery.
pub(crate) fn archive_history(work: &Path, path: &Path) -> Result<()> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let archive = work
                .join("reports")
                .join(format!("{name}-{:032x}.json", rand::random::<u128>()));
            crate::safety_io::atomic_write(&archive, &bytes)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub fn previous_dirs(root: &Path, prefix: &str) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if entry.path().is_dir()
            && entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with(&prefix.to_ascii_lowercase())
        {
            out.push(entry.path());
        }
    }
    out.sort();
    Ok(out)
}

pub fn confirm_typed_root(typed: &str, root: &Path) -> Result<()> {
    let typed = crate::cutover_wizard::normalize_typed_path(typed);
    if typed.is_empty()
        || typed != crate::cutover_wizard::normalize_typed_path(&root.to_string_lossy())
    {
        return Err(MigrateError::GateBlocked(format!(
            "the typed folder doesn't match the XAMPP folder ({})",
            root.display()
        )));
    }
    Ok(())
}

/// Deleting a retained copy at finalize ends the rollback window: the
/// folder typed again and, on a real install, the same production-write
/// authorization as the switch. A genuine test instance needs none.
pub fn authorize_retained_delete(
    root: &Path,
    typed: Option<&str>,
    allow: bool,
    what: &str,
) -> Result<()> {
    let typed = typed.ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "deleting the previous {what} ends the rollback window; type the XAMPP folder again to confirm"
        ))
    })?;
    confirm_typed_root(typed, root)?;
    if crate::php_update::test_instance::is_test_instance(root) {
        return crate::php_update::test_instance::require_genuine(root);
    }
    if !allow {
        return Err(MigrateError::GateBlocked(format!(
            "deleting the previous {what} from a real install needs production-write authorization \
             (CLI: --approve and XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1, or the app's typed-folder confirmation)"
        )));
    }
    Ok(())
}

/// Prefix of a retained folder set aside for deletion at finalize. No
/// component treats it as a retained copy to roll back to.
pub const DELETING_PREFIX: &str = "xampp-toolbox-deleting-";

/// Tests that hold a file to make a rename fail don't wait the full time.
const SET_ASIDE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// A retained folder `set_aside_for_deletion` moved, and where it was.
pub struct SetAside {
    original: PathBuf,
    doomed: PathBuf,
}

/// Renames a retained folder out of the way (one step, same folder) before
/// finalize closes its journal, so a delete that stops part-way leaves a
/// folder that's plainly scrap, not a half copy a rollback would use.
pub fn set_aside_for_deletion(dir: &Path) -> Result<SetAside> {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let doomed = dir.with_file_name(format!(
        "{DELETING_PREFIX}{name}-{:016x}",
        rand::random::<u64>()
    ));
    rename_with_retry(dir, &doomed, SET_ASIDE_TIMEOUT)?;
    Ok(SetAside {
        original: dir.to_owned(),
        doomed,
    })
}

/// A `xampp-toolbox-deleting-<name>-<16 hex>` sibling that
/// `set_aside_for_deletion(dir)` left behind (a crash between the rename and
/// the journal archive), if there is exactly one such folder.
pub fn find_set_aside(dir: &Path) -> Option<PathBuf> {
    let name = dir.file_name()?.to_string_lossy().into_owned();
    let prefix = format!("{DELETING_PREFIX}{name}-");
    let mut found = std::fs::read_dir(dir.parent()?)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_prefix(&prefix)
                .is_some_and(|rest| rest.len() == 16 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
                && e.file_type().is_ok_and(|t| t.is_dir())
        })
        .map(|e| e.path());
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// When `dir` is missing but a folder set aside for it exists, renames it
/// back so a rollback finds its retained copy. True if it did.
pub fn restore_set_aside(dir: &Path) -> Result<bool> {
    if dir.exists() {
        return Ok(false);
    }
    match find_set_aside(dir) {
        Some(doomed) => {
            rename_with_retry(&doomed, dir, SET_ASIDE_TIMEOUT)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Finalize's last step: `close` archives or removes the journal, then the
/// set-aside folder is deleted. If `close` fails the folder goes back under
/// its own name first, so the journal that's still open points at a whole
/// copy again and a rollback can use it.
pub fn close_then_delete(
    set_aside: Option<SetAside>,
    close: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if let Err(e) = close() {
        if let Some(s) = set_aside {
            if let Err(back) = rename_with_retry(&s.doomed, &s.original, SET_ASIDE_TIMEOUT) {
                return Err(MigrateError::Other(format!(
                    "{e}; the update is still open, but its previous folder couldn't be put back ({back}). \
                     Rename {} to {} by hand before rolling back or finalizing",
                    s.doomed.display(),
                    s.original.display()
                )));
            }
        }
        return Err(e);
    }
    match set_aside {
        Some(s) => delete_set_aside(&s.doomed),
        None => Ok(()),
    }
}

/// Folders a finalize set aside but couldn't delete. Nothing uses them; they
/// can be deleted by hand.
pub fn leftover_dirs(root: &Path) -> Vec<PathBuf> {
    previous_dirs(root, DELETING_PREFIX).unwrap_or_default()
}

/// Incoming copies (`php-incoming-*`, ...) an interrupted or failed
/// switch left beside the live folders.
pub fn incoming_leftovers(root: &Path) -> Vec<PathBuf> {
    [
        "php-incoming-",
        "mysql-incoming-",
        "phpmyadmin-incoming-",
        "tomcat-incoming-",
        crate::mailpit_update::layout::INCOMING_PREFIX,
    ]
    .iter()
    .flat_map(|prefix| previous_dirs(root, prefix).unwrap_or_default())
    .collect()
}

/// Copies a PHP, MariaDB or phpMyAdmin update kept beside the live folder
/// (`*-previous-*` after a finalize that kept it, `*-failed-*` after a
/// rollback). Backups leave them out, so a full upgrade must not move them
/// into the rollback folder, where deleting the old install would delete the
/// only copy. An unreadable install folder is an error, never "none"; a
/// missing one holds nothing (the callers refuse it on their own terms).
pub fn retained_component_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if !root.exists() {
        return Ok(out);
    }
    for prefix in [
        "php-previous-",
        "php-failed-",
        "mysql-previous-",
        "mysql-failed-",
        "phpmyadmin-previous-",
        "phpmyadmin-failed-",
        "tomcat-previous-",
        "tomcat-failed-",
        crate::mailpit_update::layout::PREVIOUS_PREFIX,
        crate::mailpit_update::layout::FAILED_PREFIX,
    ] {
        out.extend(previous_dirs(root, prefix)?);
    }
    out.sort();
    Ok(out)
}

/// Why a full upgrade can't go ahead while `dirs` (from
/// [`retained_component_dirs`]) are in the install folder.
pub fn retained_component_dirs_message(dirs: &[PathBuf]) -> String {
    let names: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
    format!(
        "the XAMPP folder still holds {} kept from an earlier PHP, MariaDB, phpMyAdmin or Tomcat update, or a Mailpit update: {}. Backups \
         leave these out, and the full upgrade would move them into the rollback folder, so deleting the old \
         install afterwards would delete the only copy. Move them out of the XAMPP folder, or delete them \
         (that component's Finalize, with \"delete the old folder\"), then try again",
        if dirs.len() == 1 { "a copy" } else { "copies" },
        names.join(", ")
    )
}

/// The checks' warning about `leftover_dirs` and incoming copies, if any.
pub fn leftover_warning(root: &Path) -> Option<String> {
    let mut parts = Vec::new();
    let dirs = leftover_dirs(root);
    if !dirs.is_empty() {
        let names: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
        parts.push(format!(
            "An earlier finalize couldn't finish deleting {}. Nothing uses it and backups leave it out; \
             delete it by hand to free the space.",
            names.join(", ")
        ));
    }
    let incoming = incoming_leftovers(root);
    if !incoming.is_empty() {
        let names: Vec<String> = incoming.iter().map(|d| d.display().to_string()).collect();
        parts.push(format!(
            "A switch that didn't finish left {}. Unless an update is in progress, nothing uses it; delete it by \
             hand (the next switch of that component replaces it).",
            names.join(", ")
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Deletes a folder `set_aside_for_deletion` moved, once the journal is closed.
fn delete_set_aside(doomed: &Path) -> Result<()> {
    crate::jobs::report_progress(&format!("Deleting {}", doomed.display()));
    std::fs::remove_dir_all(doomed).map_err(|e| {
        MigrateError::Other(format!(
            "the update is finalized, but the old folder could not be deleted completely ({e}); delete {} by hand",
            doomed.display()
        ))
    })
}

pub fn save_journal<T: serde::Serialize>(path: &Path, journal: &T) -> Result<()> {
    crate::safety_io::atomic_write(path, &serde_json::to_vec_pretty(journal)?)?;
    Ok(())
}

/// How long closing a journal at finalize waits out a scanner holding it.
pub const JOURNAL_CLOSE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });

/// Folder renames can briefly fail while Apache holds a PHP file open.
/// No cancellation here: the caller may already have moved the old tree.
pub fn rename_with_retry(from: &Path, to: &Path, timeout: Duration) -> Result<()> {
    retry_io(timeout, || std::fs::rename(from, to)).map_err(|e| still_in_use(from, timeout, e))
}

/// After the wait, a sharing violation or access denied on a folder rename
/// almost always means a program still has something inside it open: name
/// the usual holders instead of the bare OS text (PHP F1, MDB F5).
fn still_in_use(path: &Path, timeout: Duration, e: std::io::Error) -> MigrateError {
    if !is_lock_error(&e) {
        return e.into();
    }
    MigrateError::Other(format!(
        "{} is still in use after waiting {} s ({e}). A program has a file or folder inside it open: \
         a command prompt, PowerShell or Git Bash whose current folder is inside it, a running php.exe, mysql.exe or \
         mysqld.exe, a code editor with a project open there, a File Explorer window, a sync app such as OneDrive or \
         Dropbox, or antivirus. Close or pause it and run the step or recovery again",
        path.display(),
        timeout.as_secs()
    ))
}

pub(crate) fn is_lock_error(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::WouldBlock
    ) || (cfg!(windows)
        && matches!(
            e.raw_os_error(),
            // ERROR_ACCESS_DENIED (5, checked directly rather than only via
            // `.kind()` — an antivirus minifilter can hand back this code
            // from `kind() == Other` in some environments), ERROR_SHARING_VIOLATION
            // (32), ERROR_LOCK_VIOLATION (33).
            Some(5) | Some(32) | Some(33)
        ))
}

thread_local! {
    static LOCK_TOTALS: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

/// This job's (lock retries, milliseconds slept), including its scoped workers.
/// Without a job, counters remain local to the current thread.
pub(crate) fn lock_retry_totals() -> (u64, u64) {
    crate::jobs::job_retry_totals().unwrap_or_else(|| LOCK_TOTALS.with(|totals| totals.get()))
}

/// Like `retry_io`, but for operations that hand back a value, such as
/// opening a file antivirus or an indexer may still have locked right after
/// a download finished.
pub(crate) fn retry_io_value<T>(
    timeout: Duration,
    mut op: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let start = Instant::now();
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if is_lock_error(&e) && start.elapsed() < timeout => {
                let waiting = Instant::now();
                std::thread::sleep(Duration::from_millis(100));
                let waited = waiting.elapsed().as_millis() as u64;
                LOCK_TOTALS.with(|totals| {
                    let (count, ms) = totals.get();
                    totals.set((count + 1, ms + waited));
                });
                crate::jobs::record_lock_retry(waited);
            }
            Err(e) => return Err(e),
        }
    }
}

/// `remove_file`, waiting out antivirus or the indexer holding the file.
pub fn remove_file_with_retry(path: &Path, timeout: Duration) -> Result<()> {
    retry_io(timeout, || std::fs::remove_file(path)).map_err(|e| still_in_use(path, timeout, e))
}

/// `fs::copy`, waiting out antivirus or the indexer holding either file.
pub fn copy_with_retry(from: &Path, to: &Path, timeout: Duration) -> Result<()> {
    retry_io(timeout, || std::fs::copy(from, to).map(|_| ()))
        .map_err(|e| still_in_use(from, timeout, e))
}

/// `remove_dir_all`, waiting out antivirus or the indexer holding a file
/// inside it. A freshly-downloaded-and-extracted staging tree is exactly
/// what a scanner opens right after it's written (AP-stage access-denied).
pub fn remove_dir_all_with_retry(path: &Path, timeout: Duration) -> Result<()> {
    retry_io(timeout, || std::fs::remove_dir_all(path)).map_err(|e| still_in_use(path, timeout, e))
}

/// `create_dir_all`, waiting out antivirus or the indexer holding the
/// parent folder (e.g. mid-scan of a directory `remove_dir_all_with_retry`
/// just cleared).
pub fn create_dir_all_with_retry(path: &Path, timeout: Duration) -> Result<()> {
    retry_io(timeout, || std::fs::create_dir_all(path)).map_err(|e| still_in_use(path, timeout, e))
}

/// How long a file step after a service stop waits for a scanner's handle.
pub const FILE_LOCK_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });

fn retry_io(timeout: Duration, mut op: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    let start = Instant::now();
    loop {
        match op() {
            Ok(()) => return Ok(()),
            Err(e) if is_lock_error(&e) && start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(e) => return Err(e),
        }
    }
}

pub fn copy_verified(from: &Path, to: &Path, inventory: &FileInventory) -> Result<()> {
    crate::safety_io::separate(from, to)?;
    if inventory.schema_version != 1 || inventory.files.is_empty() {
        return Err(MigrateError::GateBlocked(
            "incoming components require a complete file-hash inventory".into(),
        ));
    }
    if to.exists() {
        return Err(MigrateError::GateBlocked(
            "incoming component folder already exists".into(),
        ));
    }
    inventory.verify(from)?;
    crate::php_update::prepare::copy_tree(from, to)?;
    inventory.verify(to)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incoming_copies_left_by_a_failed_switch_are_reported() {
        let root = std::env::temp_dir().join(format!(
            "xampp-incoming-left-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("php")).unwrap();
        assert_eq!(leftover_warning(&root), None);
        std::fs::create_dir_all(root.join("php-incoming-8.3.30")).unwrap();
        let warning = leftover_warning(&root).unwrap();
        assert!(
            warning.contains("php-incoming-8.3.30") && warning.contains("didn't finish"),
            "{warning}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tomcat_folders_are_recognised_as_incoming_and_retained() {
        let root = std::env::temp_dir().join(format!(
            "xampp-tomcat-folders-{:016x}",
            rand::random::<u64>()
        ));
        for d in [
            "tomcat",
            "tomcat-incoming-9.0.124",
            "tomcat-previous-8.5.96",
            "tomcat-failed-9.0.124",
        ] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let incoming = incoming_leftovers(&root);
        assert_eq!(incoming, vec![root.join("tomcat-incoming-9.0.124")]);
        assert!(leftover_warning(&root)
            .unwrap()
            .contains("tomcat-incoming-9.0.124"));
        let kept = retained_component_dirs(&root).unwrap();
        assert_eq!(
            kept,
            vec![
                root.join("tomcat-failed-9.0.124"),
                root.join("tomcat-previous-8.5.96")
            ]
        );
        assert!(retained_component_dirs_message(&kept).contains("Tomcat update"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mailpit_folders_are_recognised_as_incoming_and_retained() {
        let root = std::env::temp_dir().join(format!(
            "xampp-mailpit-folders-{:016x}",
            rand::random::<u64>()
        ));
        for d in [
            "mailpit",
            "mailpit-incoming-1.35.0",
            "mailpit-previous-1.34.0",
            "mailpit-failed-20261128-101500",
        ] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        assert_eq!(
            incoming_leftovers(&root),
            vec![root.join("mailpit-incoming-1.35.0")]
        );
        let kept = retained_component_dirs(&root).unwrap();
        assert_eq!(
            kept,
            vec![
                root.join("mailpit-failed-20261128-101500"),
                root.join("mailpit-previous-1.34.0")
            ]
        );
        assert!(retained_component_dirs_message(&kept).contains("Mailpit update"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn open_records_are_found_from_the_work_folder_alone() {
        let work =
            std::env::temp_dir().join(format!("xampp-open-records-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&work).unwrap();
        assert!(open_records(&work).is_empty());
        std::fs::write(
            work.join(Component::TablespaceRepair.journal_file()),
            br#"{"step":"files_out"}"#,
        )
        .unwrap();
        std::fs::write(
            work.join(Component::Php.journal_file()),
            br#"{"step":"rolled_back"}"#,
        )
        .unwrap();
        std::fs::write(
            work.join(Component::PhpMyAdmin.journal_file()),
            b"{truncated",
        )
        .unwrap();
        let records = open_records(&work);
        let shown: Vec<(&str, &str)> = records
            .iter()
            .map(|r| (r.what.as_str(), r.detail.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("phpMyAdmin update", "damaged"),
                ("MariaDB tablespace repair", "files_out")
            ],
            "a closed PHP journal isn't listed"
        );
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn another_component_or_corrupt_journal_blocks_the_switch() {
        let root = std::env::temp_dir().join(format!(
            "xampp-component-gate-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let journal = root.join(Component::PhpMyAdmin.journal_file());
        std::fs::write(&journal, br#"{"step":"switched"}"#).unwrap();
        assert!(ensure_no_other_update(&root, Component::Php).is_err());
        std::fs::write(&journal, br#"{"step":"rolled_back"}"#).unwrap();
        assert!(ensure_no_other_update(&root, Component::Php).is_ok());
        std::fs::write(&journal, b"broken").unwrap();
        assert!(ensure_no_other_update(&root, Component::Php).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn deleting_a_real_installs_retained_copy_needs_the_folder_and_authorization() {
        let root = std::env::temp_dir().join(format!(
            "xampp-retained-delete-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let typed = root.to_string_lossy().into_owned();
        let refused = |typed: Option<&str>, allow| {
            authorize_retained_delete(&root, typed, allow, "PHP")
                .unwrap_err()
                .to_string()
        };
        assert!(refused(None, true).contains("type the XAMPP folder"));
        assert!(refused(Some("C:\\elsewhere"), true).contains("doesn't match"));
        assert!(refused(Some(&typed), false).contains("production-write authorization"));
        authorize_retained_delete(&root, Some(&typed), true, "PHP").unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_journal_that_wont_close_gets_its_previous_folder_back() {
        let root =
            std::env::temp_dir().join(format!("xampp-set-aside-{:016x}", rand::random::<u64>()));
        let previous = root.join("php-previous-8.2.12");
        std::fs::create_dir_all(&previous).unwrap();
        std::fs::write(previous.join("php.exe"), "old PHP").unwrap();

        let set_aside = set_aside_for_deletion(&previous).unwrap();
        assert!(!previous.exists());
        assert_eq!(leftover_dirs(&root).len(), 1);
        let failed = close_then_delete(Some(set_aside), || {
            Err(MigrateError::Other("journal held".into()))
        });
        assert!(failed.unwrap_err().to_string().contains("journal held"));
        assert_eq!(
            std::fs::read_to_string(previous.join("php.exe")).unwrap(),
            "old PHP"
        );
        assert!(leftover_dirs(&root).is_empty());

        let set_aside = set_aside_for_deletion(&previous).unwrap();
        close_then_delete(Some(set_aside), || Ok(())).unwrap();
        assert!(!previous.exists());
        assert!(
            leftover_dirs(&root).is_empty(),
            "the set-aside folder was deleted"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_set_aside_folder_left_by_a_crash_is_found_and_renamed_back() {
        let root =
            std::env::temp_dir().join(format!("xampp-set-aside-{:016x}", rand::random::<u64>()));
        let previous = root.join("mysql-previous-10.4.32");
        std::fs::create_dir_all(&previous).unwrap();
        std::fs::write(previous.join("marker"), "old").unwrap();
        let _crashed_before_close = set_aside_for_deletion(&previous).unwrap();
        assert!(!previous.exists());
        assert!(find_set_aside(&previous).is_some());
        assert!(restore_set_aside(&previous).unwrap());
        assert_eq!(
            std::fs::read_to_string(previous.join("marker")).unwrap(),
            "old"
        );
        assert!(!restore_set_aside(&previous).unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_full_upgrade_is_blocked_by_any_open_component_journal() {
        let root = std::env::temp_dir().join(format!(
            "xampp-component-open-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        assert!(ensure_no_component_update_open(&root).is_ok());
        let journal = root.join(Component::Php.journal_file());
        std::fs::write(&journal, br#"{"step":"switched"}"#).unwrap();
        assert!(ensure_no_component_update_open(&root).is_err());
        std::fs::write(&journal, br#"{"step":"rolled_back"}"#).unwrap();
        assert!(ensure_no_component_update_open(&root).is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(all(test, windows))]
mod lock_retry_tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn hashing_retries_a_locked_file_and_counts_only_this_worker() {
        let dir = std::env::temp_dir().join(format!("hash-lock-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file.txt");
        std::fs::write(&path, b"contents").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let before = lock_retry_totals();
        let release = std::thread::spawn(move || {
            assert_eq!(lock_retry_totals(), (0, 0));
            std::thread::sleep(Duration::from_millis(250));
            drop(held);
        });
        assert_eq!(
            crate::hash::sha256_file(&path).unwrap(),
            crate::hash::sha256_bytes(b"contents")
        );
        let after = lock_retry_totals();
        assert!(after.0 > before.0);
        assert!(after.1 >= before.1 + 100);
        release.join().unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn copy_and_remove_wait_out_a_scanner_holding_the_file() {
        let dir =
            std::env::temp_dir().join(format!("xampp-lock-retry-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, copy) = (dir.join("t.ibd"), dir.join("t.copy"));
        std::fs::write(&file, b"tablespace").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&file)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        copy_with_retry(&file, &copy, FILE_LOCK_TIMEOUT).unwrap();
        release.join().unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"tablespace");

        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&file)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        remove_file_with_retry(&file, FILE_LOCK_TIMEOUT).unwrap();
        release.join().unwrap();
        assert!(!file.exists());

        // A folder a program keeps something open in: the rename names the holders.
        let folder = dir.join("php");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("php.exe"), b"x").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(folder.join("php.exe"))
            .unwrap();
        let refused = rename_with_retry(&folder, &dir.join("php-old"), Duration::from_millis(300))
            .unwrap_err()
            .to_string();
        drop(held);
        assert!(
            refused.contains("still in use") && refused.contains("command prompt"),
            "{refused}"
        );
        assert!(folder.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
