//! The journal for set up, switch back and remove
//! (`<work>\mailpit-update-journal.json`). It is written before the first
//! change and after each step, so an interrupted run is finished or undone
//! from it and from what is on disk (docs/SERVERS_AND_MAILPIT_PLAN.md §2.6).
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

pub const JOURNAL_FILE: &str = "mailpit-update-journal.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    /// Mercury to Mailpit.
    Setup,
    /// Mailpit stopped and Mercury back on.
    SwitchBack,
    /// Mailpit moved to a newer release (`update.rs`).
    Update,
    /// Mailpit's files deleted.
    Remove,
}

/// In order within one operation: a later step implies the earlier ones
/// happened. `Done` and `RolledBack` close the journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    // Set up.
    Started,
    MercuryOff,
    Installed,
    Running,
    Verified,
    TaskRegistered,
    // Switch back.
    SwitchBackStarted,
    MailpitStopped,
    TaskRemoved,
    MercuryOn,
    // Update.
    UpdateStarted,
    IncomingReady,
    OldStopped,
    Swapped,
    Moved,
    Restarted,
    // Remove.
    RemoveStarted,
    FilesRemoved,
    // Closed.
    Done,
    RolledBack,
}

/// What a rollback or a switch back needs to know about Mercury.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MercuryRecord {
    /// There is a `MercuryMail` folder.
    pub present: bool,
    /// One of its services was running when set up began.
    pub was_running: bool,
    /// Set up turned it off (it wasn't already off), so a rollback or a
    /// switch back turns it on again. Saved before the first change.
    pub we_turned_off: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Journal {
    pub operation: Operation,
    pub step: Step,
    pub xampp_root: PathBuf,
    /// The Mailpit version being set up (or the installed one).
    pub version: String,
    pub smtp_port: u16,
    pub http_port: u16,
    /// Set up also registers the task.
    pub start_with_windows: bool,
    pub task_name: String,
    pub mercury: MercuryRecord,
    /// The `.bat` files set up wrote (new files, not ones that were already
    /// there and identical).
    pub bat_written: Vec<String>,
    /// Where a rollback put the folder aside.
    pub failed_dir: Option<PathBuf>,
    /// Update only: the version being replaced.
    #[serde(default)]
    pub from_version: Option<String>,
    /// Update only: where the old `mailpit` folder goes.
    #[serde(default)]
    pub previous_dir: Option<PathBuf>,
    /// Update only: Mailpit was running when the update began.
    #[serde(default)]
    pub was_running: bool,
    /// Update only: a copy of the database files was kept in the previous
    /// folder, so a rollback can put the old version's database back as it was.
    #[serde(default)]
    pub data_backed_up: bool,
    /// Update only: the `.bat` files rewritten because their content changed
    /// (a rollback writes the old content back when they are still exactly
    /// what the update wrote).
    #[serde(default)]
    pub bats_rewritten: Vec<String>,
    /// Why it was rolled back, or what stopped it.
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Journal {
    pub fn new(
        operation: Operation,
        xampp_root: &Path,
        version: &str,
        smtp_port: u16,
        http_port: u16,
    ) -> Self {
        let now = Utc::now();
        Self {
            operation,
            step: match operation {
                Operation::Setup => Step::Started,
                Operation::SwitchBack => Step::SwitchBackStarted,
                Operation::Update => Step::UpdateStarted,
                Operation::Remove => Step::RemoveStarted,
            },
            xampp_root: xampp_root.to_path_buf(),
            version: version.to_owned(),
            smtp_port,
            http_port,
            start_with_windows: false,
            task_name: super::task::TASK_NAME.to_owned(),
            mercury: MercuryRecord::default(),
            bat_written: Vec::new(),
            failed_dir: None,
            from_version: None,
            previous_dir: None,
            was_running: false,
            data_backed_up: false,
            bats_rewritten: Vec::new(),
            error: None,
            started_at: now,
            updated_at: now,
        }
    }

    pub fn is_open(&self) -> bool {
        !matches!(self.step, Step::Done | Step::RolledBack)
    }

    pub fn set(&mut self, work: &Path, step: Step) -> Result<()> {
        self.step = step;
        self.save(work)
    }

    pub fn save(&mut self, work: &Path) -> Result<()> {
        self.updated_at = Utc::now();
        crate::component_swap::save_journal(&journal_path(work), self)
    }
}

pub fn journal_path(work: &Path) -> PathBuf {
    work.join(JOURNAL_FILE)
}

/// Missing is `None`; present but unreadable is an error, never "no change
/// in progress".
pub fn load_journal(work: &Path) -> Result<Option<Journal>> {
    match std::fs::read(journal_path(work)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "the Mailpit recovery journal ({JOURNAL_FILE}) is unreadable; preserve it and restore a \
                 readable copy before changing Mailpit again"
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The open journal, if any: `Some` blocks every other Mailpit change.
pub fn open_journal(work: &Path) -> Result<Option<Journal>> {
    Ok(load_journal(work)?.filter(Journal::is_open))
}

/// How an open journal reads in a refusal.
pub fn describe(j: &Journal) -> String {
    let what = match j.operation {
        Operation::Setup => "setting up Mailpit",
        Operation::SwitchBack => "switching back to Mercury",
        Operation::Update => "updating Mailpit",
        Operation::Remove => "removing Mailpit",
    };
    format!(
        "{what} was interrupted (it got as far as \"{}\")",
        format!("{:?}", j.step).to_lowercase()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_journal_round_trips_and_closes_on_done_or_rolled_back() {
        let work = std::env::temp_dir().join(format!("xt-mpj-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&work).unwrap();
        assert!(load_journal(&work).unwrap().is_none());
        let mut j = Journal::new(Operation::Setup, Path::new(r"D:\xampp"), "1.34.0", 25, 8025);
        j.set(&work, Step::Installed).unwrap();
        assert!(open_journal(&work).unwrap().is_some());
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(journal_path(&work)).unwrap()).unwrap();
        assert_eq!(raw["step"], "installed");
        j.set(&work, Step::Done).unwrap();
        assert!(open_journal(&work).unwrap().is_none());
        j.set(&work, Step::RolledBack).unwrap();
        assert!(open_journal(&work).unwrap().is_none());
        std::fs::write(journal_path(&work), b"{").unwrap();
        assert!(load_journal(&work).is_err());
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn steps_are_in_order() {
        assert!(Step::Started < Step::MercuryOff);
        assert!(Step::MercuryOff < Step::Installed);
        assert!(Step::Installed < Step::Running);
        assert!(Step::Running < Step::Verified);
        assert!(Step::Verified < Step::TaskRegistered);
    }
}
