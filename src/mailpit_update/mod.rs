//! Mailpit in place of Mercury for test mail (docs/SERVERS_AND_MAILPIT_PLAN.md
//! Part A, step B6): releases from GitHub (`release`), where files go and
//! which arguments Mailpit always gets (`layout`), the read-only check and the
//! test start (`check`), the scheduled task for Start with Windows (`task`),
//! set up with automatic rollback and crash recovery (`setup`), switching back
//! to Mercury and removing Mailpit (`back`), and start, stop and the task
//! switch (`control`). Everything the machine does goes through `env`, so the
//! logic is tested against fakes.
//!
//! Update and finalize (`update`), the full-upgrade carry (`carry`), Turn off
//! and Turn back on (`power`) and the short read-only picture (`summary`)
//! are B6b.
pub mod back;
pub mod carry;
pub mod check;
pub mod control;
pub mod env;
pub mod journal;
pub mod layout;
pub mod power;
pub mod probe;
pub mod release;
pub mod setup;
pub mod summary;
pub mod task;
pub mod update;

#[cfg(test)]
mod setup_tests;
#[cfg(test)]
mod update_tests;

use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::safety_io::OperationGuard;

/// What every Mailpit change that writes needs to say who is asking.
#[derive(Debug, Clone, Copy)]
pub struct Common<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    /// The install folder typed again to confirm.
    pub typed_root: &'a str,
    pub allow_production_writes: bool,
}

/// The locks a change holds, and the folder it is for.
pub(crate) struct Gate {
    pub root: PathBuf,
    _production: OperationGuard,
    _work: OperationGuard,
}

/// Exactly the authorization other component writes need: production-write
/// permission (CLI: `--approve` with `--confirm-root` and
/// `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1`, or typing the folder in the
/// app) and the typed folder. Administrator rights are asked for by each
/// change that needs them.
pub(crate) fn authorize(root: &Path, typed: &str, allow: bool, action: &str) -> Result<()> {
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

/// Paths, authorization and locks, in the order the other component writes
/// use. Refuses while another component's journal, a local configuration
/// change or a full upgrade is open.
pub(crate) fn gate(c: &Common, action: &str) -> Result<Gate> {
    let root = crate::mariadb_update::resolve_root(c.xampp_root)?;
    gate_for(root, c, action)
}

/// [`gate`] for a root that is already known (recovery takes it from the
/// journal).
pub(crate) fn gate_for(root: PathBuf, c: &Common, action: &str) -> Result<Gate> {
    crate::safety_io::separate(&root, c.work_root)?;
    crate::safety_io::require_supported_paths(&root, c.work_root)?;
    authorize(&root, c.typed_root, c.allow_production_writes, action)?;
    let production = crate::safety_io::operation_lock(&root)?;
    let work = crate::work_root_guard::assert_independent_work_root_access(
        c.work_root,
        &action.to_lowercase(),
    )?;
    crate::component_swap::ensure_no_other_update(
        c.work_root,
        crate::component_swap::Component::Mailpit,
    )?;
    crate::component_swap::ensure_no_full_upgrade_open_for(c.work_root, &action.to_lowercase())?;
    Ok(Gate {
        root,
        _production: production,
        _work: work,
    })
}

/// Refuses while a Mailpit change is open (it must be recovered first).
pub(crate) fn ensure_no_open_change(work: &Path) -> Result<()> {
    if let Some(j) = journal::open_journal(work)? {
        return Err(MigrateError::GateBlocked(format!(
            "{}; run `mailpit recover` to finish or undo it first",
            journal::describe(&j)
        )));
    }
    Ok(())
}

/// A folder name that isn't taken: `<prefix><timestamp>`, then `-2`, `-3`...
pub(crate) fn unused_name(root: &Path, prefix: &str, suffix: &str) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let base = format!("{prefix}{stamp}{suffix}");
    let mut candidate = root.join(&base);
    let mut n = 2;
    while candidate.exists() {
        candidate = root.join(format!("{base}-{n}"));
        n += 1;
    }
    candidate
}
