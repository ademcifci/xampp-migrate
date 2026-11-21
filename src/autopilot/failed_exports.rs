//! Database exports that failed during preparation, decided on from the
//! automatic upgrade itself instead of sending the person to Advanced mode.
//!
//! Every failed export is shown with the error the dump recorded, because
//! the cause decides what helps: a database that didn't fit on the drive
//! needs space, not a repair. Only a failure with the table-corruption
//! signature (the same one the cutover wizard's "Repair or exclude" step
//! acts on) can be repaired or excluded here:
//!
//! * **Repair** runs the same `mariadb-check --auto-repair` the wizard runs,
//!   against production. It changes the live database, so it needs
//!   administrator rights and the XAMPP folder typed, like the upgrade.
//! * **Exclude** leaves the database out of the backup, recorded as a
//!   confirmed exclusion. The upgrade still touches its files, and nothing
//!   could restore it.
//!
//! Applying the choices doesn't export anything itself: it puts the
//! database export and the backup check back to "not done", so resuming the
//! preparation exports again (with the exclusions) and carries on from there.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::cutover_wizard::repair::{is_corruption_signature, repair_database};
use crate::cutover_wizard::{CorruptDbAction, CorruptDbActionEntry, ProductionAuthorization};
use crate::error::{MigrateError, Result};

use super::prepare::{existing_run, lock, PrepareTask};
use super::run::{save_run, AutopilotRun, RunState, Secrets, TaskStatus};

/// One database whose export failed.
#[derive(Debug, Clone, Serialize)]
pub struct FailedExport {
    pub name: String,
    /// What the export recorded.
    pub error: String,
    /// The failure is table corruption, so repair or exclusion applies.
    /// Anything else has to be fixed at its cause before resuming.
    pub can_repair: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FailedExportsView {
    pub backup_dir: PathBuf,
    pub items: Vec<FailedExport>,
    /// Databases already excluded as confirmed corrupt in this run.
    pub excluded: Vec<String>,
}

fn failures(run: &AutopilotRun) -> Option<(PathBuf, Vec<FailedExport>)> {
    let dir = super::executor::backup_dir_from_run(run).ok()?;
    let manifest = crate::manifest::BackupManifest::load(&dir).ok()?;
    let items = manifest
        .databases
        .iter()
        .filter(|r| !r.success)
        .map(|r| {
            let error = r.error.clone().unwrap_or_default();
            FailedExport {
                name: r.name.clone(),
                can_repair: is_corruption_signature(&error),
                error: if error.is_empty() {
                    "the export failed without recording why".into()
                } else {
                    error
                },
            }
        })
        .collect();
    Some((dir, items))
}

/// The failed exports of the run's backup, for the screen. `None` when the
/// run has no backup yet, it can't be read, or nothing failed.
pub fn failed_exports(work_root: &Path) -> Result<Option<FailedExportsView>> {
    let Some(run) = super::run::load_run(work_root)? else {
        return Ok(None);
    };
    Ok(failures(&run)
        .filter(|(_, items)| !items.is_empty())
        .map(|(backup_dir, items)| FailedExportsView {
            backup_dir,
            items,
            excluded: run.confirmed_corrupt_exclusions.clone(),
        }))
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ResolveReport {
    pub repaired: Vec<String>,
    /// Repair ran but tables are still broken (or it couldn't run), with why.
    pub still_broken: Vec<String>,
    pub excluded: Vec<String>,
}

/// How a repair is carried out; the real one reaches production.
pub trait Repairer {
    /// `Ok(None)`: repaired. `Ok(Some(why))`: still broken.
    fn repair(
        &self,
        production_root: &Path,
        database: &str,
        password: Option<&str>,
        allow_unverified_server: bool,
    ) -> Result<Option<String>>;
}

pub struct RealRepairer;

impl Repairer for RealRepairer {
    fn repair(
        &self,
        production_root: &Path,
        database: &str,
        password: Option<&str>,
        allow_unverified_server: bool,
    ) -> Result<Option<String>> {
        let outcome =
            repair_database(production_root, database, password, allow_unverified_server)?;
        Ok((!outcome.repaired).then_some(outcome.detail))
    }
}

/// Applies the choices and leaves the run ready to resume: repairs first
/// (production; needs `authorization`), then records the exclusions and sets
/// the database export and the backup check back to "not done".
///
/// Refused, with nothing changed, when a choice names a database that didn't
/// fail with the corruption signature, when a repair is asked for without an
/// authorization for this install, while preparation is running, or once the
/// upgrade itself has started.
pub fn resolve_failed_exports_with(
    work_root: &Path,
    actions: Vec<CorruptDbActionEntry>,
    authorization: Option<&ProductionAuthorization>,
    secrets: &Secrets,
    repairer: &dyn Repairer,
) -> Result<ResolveReport> {
    crate::work_root_guard::assert_autopilot_may_start(work_root)?;
    let _lock = lock(work_root)?;
    let mut run = existing_run(work_root)?;
    let _production = crate::safety_io::operation_lock(&run.inputs.production_root)?;
    crate::safety_io::separate(&run.inputs.production_root, work_root)?;
    crate::phpmyadmin_update::storage_repair::ensure_no_pending(work_root)?;
    crate::component_swap::ensure_no_component_update_open(work_root)?;
    if let Some(session) = crate::cutover_wizard::checked_session(work_root)? {
        if crate::cutover_wizard::recovery_pending(&session)? {
            return Err(MigrateError::GateBlocked(
                "recover the pending upgrade before resolving failed exports. Nothing was changed"
                    .into(),
            ));
        }
    }
    if run.cutover.as_ref().is_some_and(|c| !c.rehearsal) {
        return Err(MigrateError::GateBlocked(
            "the upgrade has started, so the backup can't change now. Nothing was changed".into(),
        ));
    }
    if !matches!(run.state, RunState::Failed | RunState::Cancelled) {
        return Err(MigrateError::GateBlocked(
            "the preparation hasn't stopped on a failed database export, so there is nothing to decide. Nothing was changed"
                .into(),
        ));
    }
    let (_, failed) = failures(&run).ok_or_else(|| {
        MigrateError::GateBlocked(
            "this preparation's backup can't be read, so its failed exports aren't known. Nothing was changed".into(),
        )
    })?;
    let mut chosen: Vec<(String, CorruptDbAction, bool)> = Vec::new();
    for entry in &actions {
        let Some(item) = failed
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(&entry.name))
        else {
            return Err(MigrateError::GateBlocked(format!(
                "{} isn't a database whose export failed in this backup. Nothing was changed",
                entry.name
            )));
        };
        if entry.action != CorruptDbAction::LeaveFailing && !item.can_repair {
            return Err(MigrateError::GateBlocked(format!(
                "{} didn't fail because of table corruption ({}), so it can't be repaired or excluded here; fix \
                 the cause and resume. Nothing was changed",
                item.name, item.error
            )));
        }
        if chosen
            .iter()
            .any(|(n, _, _)| n.eq_ignore_ascii_case(&item.name))
        {
            return Err(MigrateError::GateBlocked(format!(
                "{} was given two choices. Nothing was changed",
                item.name
            )));
        }
        chosen.push((
            item.name.clone(),
            entry.action,
            entry.allow_unverified_server,
        ));
    }
    let repairing = chosen.iter().any(|(_, a, _)| *a == CorruptDbAction::Repair);
    if repairing
        && !authorization.is_some_and(|a| a.covers_install_root(&run.inputs.production_root))
    {
        return Err(MigrateError::GateBlocked(
            "repairing changes your live database, so it needs administrator rights and the XAMPP folder typed to \
             confirm. Nothing was changed"
                .into(),
        ));
    }
    if repairing {
        crate::install_registry::claim(
            &run.inputs.production_root,
            work_root,
            crate::install_registry::Scope::Upgrade,
        )?;
    }

    let password = secrets
        .db_password
        .clone()
        .or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok());
    let mut report = ResolveReport::default();
    for (name, action, allow_unverified) in &chosen {
        match action {
            CorruptDbAction::Repair => {
                crate::jobs::check_cancelled()?;
                crate::jobs::report_progress(&format!("Repairing database: {name}"));
                match repairer.repair(
                    &run.inputs.production_root,
                    name,
                    password.as_deref(),
                    *allow_unverified,
                ) {
                    Ok(None) => report.repaired.push(name.clone()),
                    Ok(Some(why)) => report.still_broken.push(format!("{name} ({why})")),
                    Err(e) => report.still_broken.push(format!("{name} ({e})")),
                }
            }
            CorruptDbAction::Exclude => report.excluded.push(name.clone()),
            CorruptDbAction::LeaveFailing => {}
        }
    }

    for name in &report.excluded {
        if !run
            .confirmed_corrupt_exclusions
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
        {
            run.confirmed_corrupt_exclusions.push(name.clone());
        }
    }
    // The export runs again on resume, and everything after it with it.
    for task in [PrepareTask::BackupDatabases, PrepareTask::VerifyBackup] {
        let rec = run.record_mut(task);
        rec.status = TaskStatus::Pending;
        rec.message = "waiting to run again after your choices for the failed exports".into();
    }
    save_run(&mut run)?;
    crate::diagnostics::record(
        "failed_exports_resolved",
        "autopilot",
        &format!(
            "repaired {}, still broken {}, excluded {}",
            report.repaired.len(),
            report.still_broken.len(),
            report.excluded.len()
        ),
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autopilot::run::AutopilotInputs;
    use crate::manifest::{BackupManifest, DatabaseExportRecord};
    use std::cell::RefCell;

    const CORRUPT: &str =
        "mysqldump: Got error: 1932: \"Table 'shop.orders' doesn't exist in engine\"";
    const NO_SPACE: &str = "not enough free space is left on the work folder's drive to export big";

    struct Fixture {
        base: PathBuf,
        work: PathBuf,
        prod: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn record(name: &str, error: Option<&str>) -> DatabaseExportRecord {
        DatabaseExportRecord {
            name: name.into(),
            sql_file: PathBuf::from(format!("sql/{name}.sql")),
            bytes: 0,
            sha256: String::new(),
            success: error.is_none(),
            error: error.map(str::to_owned),
        }
    }

    /// A run that stopped with a backup holding one healthy export, one
    /// corrupt database and one that didn't fit on the drive.
    fn fixture(tag: &str) -> Fixture {
        let base = std::env::temp_dir().join(format!(
            "xampp-failed-exports-{tag}-{:016x}",
            rand::random::<u64>()
        ));
        let (work, prod) = (base.join("work"), base.join("xampp"));
        let backup = work.join("backups").join("20261114-000000");
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::create_dir_all(&prod).unwrap();
        let mut manifest: BackupManifest =
            serde_json::from_str(crate::backup::EMPTY_MANIFEST_FOR_TESTS).unwrap();
        manifest.databases = vec![
            record("blog", None),
            record("shop", Some(CORRUPT)),
            record("big", Some(NO_SPACE)),
        ];
        manifest.save(&backup).unwrap();

        let mut run = AutopilotRun::new(AutopilotInputs {
            work_root: work.clone(),
            production_root: prod.clone(),
            rollback_root: base.join("xampp-old"),
            staged_version: "9.9.9".into(),
            archive_path: None,
            databases: vec![],
            exclude_databases: vec![],
            allow_partial_backup: false,
            wordpress_sites: vec![],
            preserve_acls: false,
            keep_test_stack_running: false,
            rollback_on_http_regression: true,
            extra_health_urls: vec![],
            accept_weak_baseline: false,
        });
        for task in [PrepareTask::BackupFiles, PrepareTask::BackupDatabases] {
            let rec = run.record_mut(task);
            rec.status = TaskStatus::Done;
            rec.output = serde_json::json!({ "backup_dir": backup });
        }
        run.record_mut(PrepareTask::BackupDatabases).status = TaskStatus::Failed;
        run.state = RunState::Failed;
        save_run(&mut run).unwrap();
        Fixture { base, work, prod }
    }

    fn entry(name: &str, action: CorruptDbAction) -> CorruptDbActionEntry {
        CorruptDbActionEntry {
            name: name.into(),
            action,
            allow_unverified_server: false,
        }
    }

    /// Records what it was asked to repair; says `still_broken` for those.
    struct FakeRepairer {
        asked: RefCell<Vec<String>>,
        still_broken: Vec<&'static str>,
    }

    impl Repairer for FakeRepairer {
        fn repair(
            &self,
            _: &Path,
            database: &str,
            _: Option<&str>,
            _: bool,
        ) -> Result<Option<String>> {
            self.asked.borrow_mut().push(database.to_owned());
            Ok(self
                .still_broken
                .contains(&database)
                .then(|| "still broken after repair: shop.orders".to_owned()))
        }
    }

    fn repairer(still_broken: &[&'static str]) -> FakeRepairer {
        FakeRepairer {
            asked: RefCell::new(Vec::new()),
            still_broken: still_broken.to_vec(),
        }
    }

    fn authorization(f: &Fixture) -> ProductionAuthorization {
        ProductionAuthorization::granted_for_install_for_test(&f.prod)
    }

    #[test]
    fn repair_refuses_an_installation_owned_by_another_operation_without_calling_the_repairer() {
        let f = fixture("repair-contention");
        let fake = repairer(&[]);
        let run_path = super::super::run::run_path(&f.work);
        let before = std::fs::read(&run_path).unwrap();
        let prod = f.prod.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _guard = crate::safety_io::operation_lock(&prod).unwrap();
            ready_tx.send(()).unwrap();
            done_rx.recv().unwrap();
        });
        ready_rx.recv().unwrap();
        let result = resolve_failed_exports_with(
            &f.work,
            vec![entry("shop", CorruptDbAction::Repair)],
            Some(&authorization(&f)),
            &Secrets::default(),
            &fake,
        );
        done_tx.send(()).unwrap();
        holder.join().unwrap();
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("another migration operation"));
        assert!(fake.asked.borrow().is_empty());
        assert_eq!(std::fs::read(&run_path).unwrap(), before);
    }

    #[test]
    fn repair_refuses_component_and_storage_recovery_without_changing_the_run() {
        let f = fixture("repair-pending");
        let fake = repairer(&[]);
        let run_path = super::super::run::run_path(&f.work);
        let before = std::fs::read(&run_path).unwrap();
        for (rel, body) in [
            ("mariadb-update-journal.json", r#"{"step":"switched"}"#),
            ("phpmyadmin-storage-repair.json", "unreadable repair"),
        ] {
            let path = f.work.join(rel);
            std::fs::write(&path, body).unwrap();
            let refused = resolve_failed_exports_with(
                &f.work,
                vec![entry("shop", CorruptDbAction::Repair)],
                Some(&authorization(&f)),
                &Secrets::default(),
                &fake,
            )
            .unwrap_err()
            .to_string();
            assert!(
                refused.contains("still open") || refused.contains("storage repair journal"),
                "{refused}"
            );
            assert!(fake.asked.borrow().is_empty());
            assert_eq!(std::fs::read(&run_path).unwrap(), before);
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn repair_checks_another_work_folders_recovery_under_the_installation_lock() {
        let f = fixture("repair-other-work");
        let fake = repairer(&[]);
        let other = f.base.join("other-work");
        std::fs::create_dir_all(&other).unwrap();
        {
            let _guard = crate::safety_io::operation_lock(&f.prod).unwrap();
            crate::install_registry::claim(
                &f.prod,
                &other,
                crate::install_registry::Scope::Upgrade,
            )
            .unwrap();
        }
        std::fs::write(
            other.join("php-update-journal.json"),
            r#"{"step":"switched"}"#,
        )
        .unwrap();
        let refused = resolve_failed_exports_with(
            &f.work,
            vec![entry("shop", CorruptDbAction::Repair)],
            Some(&authorization(&f)),
            &Secrets::default(),
            &fake,
        )
        .unwrap_err()
        .to_string();
        assert!(refused.contains("unfinished update"), "{refused}");
        assert!(fake.asked.borrow().is_empty());
        assert_eq!(
            existing_run(&f.work)
                .unwrap()
                .record(PrepareTask::BackupDatabases)
                .status,
            TaskStatus::Failed
        );
    }

    #[test]
    fn every_failed_export_is_listed_with_its_error_and_whether_repair_applies() {
        let f = fixture("list");
        let view = failed_exports(&f.work).unwrap().expect("failures");
        let shown: Vec<(&str, bool)> = view
            .items
            .iter()
            .map(|i| (i.name.as_str(), i.can_repair))
            .collect();
        assert_eq!(shown, [("shop", true), ("big", false)]);
        assert!(view.items[0].error.contains("1932"));
        assert!(view.items[1].error.contains("not enough free space"));
        assert!(view.backup_dir.ends_with("20261114-000000"));
    }

    #[test]
    fn excluding_records_the_exclusion_and_sets_the_export_to_run_again() {
        let f = fixture("exclude");
        let fake = repairer(&[]);
        let report = resolve_failed_exports_with(
            &f.work,
            vec![entry("SHOP", CorruptDbAction::Exclude)],
            None,
            &Secrets::default(),
            &fake,
        )
        .unwrap();
        assert_eq!(report.excluded, ["shop"]);
        assert!(
            fake.asked.borrow().is_empty(),
            "an exclusion sends nothing to the server"
        );

        let run = existing_run(&f.work).unwrap();
        assert_eq!(run.confirmed_corrupt_exclusions, ["shop"]);
        for task in [PrepareTask::BackupDatabases, PrepareTask::VerifyBackup] {
            assert_eq!(run.record(task).status, TaskStatus::Pending, "{task:?}");
        }
        assert_eq!(
            run.record(PrepareTask::BackupFiles).status,
            TaskStatus::Done,
            "the file copy is kept"
        );

        // The next export leaves it out as a confirmed exclusion: still a
        // full backup for the upgrade's purposes.
        let opts = super::super::executor::backup_options(&run, &Secrets::default());
        assert_eq!(opts.exclude_databases, ["shop"]);
        assert_eq!(opts.confirmed_corrupt_exclusions, ["shop"]);
    }

    #[test]
    fn a_repair_needs_the_authorization_for_this_install_and_reports_what_is_still_broken() {
        let f = fixture("repair");
        let fake = repairer(&[]);
        let refused = resolve_failed_exports_with(
            &f.work,
            vec![entry("shop", CorruptDbAction::Repair)],
            None,
            &Secrets::default(),
            &fake,
        )
        .unwrap_err()
        .to_string();
        assert!(
            refused.contains("administrator rights") && refused.contains("Nothing was changed"),
            "{refused}"
        );
        assert!(fake.asked.borrow().is_empty());
        assert_eq!(
            existing_run(&f.work)
                .unwrap()
                .record(PrepareTask::BackupDatabases)
                .status,
            TaskStatus::Failed
        );

        let other =
            ProductionAuthorization::granted_for_install_for_test(&f.base.join("another-xampp"));
        assert!(resolve_failed_exports_with(
            &f.work,
            vec![entry("shop", CorruptDbAction::Repair)],
            Some(&other),
            &Secrets::default(),
            &fake,
        )
        .is_err());
        assert!(
            fake.asked.borrow().is_empty(),
            "an authorization for another install repairs nothing"
        );

        let report = resolve_failed_exports_with(
            &f.work,
            vec![entry("shop", CorruptDbAction::Repair)],
            Some(&authorization(&f)),
            &Secrets::default(),
            &fake,
        )
        .unwrap();
        assert_eq!(report.repaired, ["shop"]);
        assert_eq!(*fake.asked.borrow(), ["shop"]);
        let run = existing_run(&f.work).unwrap();
        assert!(
            run.confirmed_corrupt_exclusions.is_empty(),
            "a repaired database is backed up, not excluded"
        );
        assert_eq!(
            run.record(PrepareTask::BackupDatabases).status,
            TaskStatus::Pending
        );

        // A repair that doesn't fix it is said so; the export still runs
        // again and will show whether it is exportable now.
        let f2 = fixture("repair-fails");
        let stubborn = repairer(&["shop"]);
        let report = resolve_failed_exports_with(
            &f2.work,
            vec![entry("shop", CorruptDbAction::Repair)],
            Some(&authorization(&f2)),
            &Secrets::default(),
            &stubborn,
        )
        .unwrap();
        assert!(report.repaired.is_empty());
        assert!(
            report.still_broken[0].contains("shop")
                && report.still_broken[0].contains("still broken")
        );
    }

    #[test]
    fn only_corruption_can_be_repaired_or_excluded_and_nothing_is_half_applied() {
        let f = fixture("refuse");
        let fake = repairer(&[]);
        for (actions, needle) in [
            (
                vec![entry("big", CorruptDbAction::Exclude)],
                "didn't fail because of table corruption",
            ),
            (
                vec![entry("big", CorruptDbAction::Repair)],
                "didn't fail because of table corruption",
            ),
            (
                vec![entry("blog", CorruptDbAction::Exclude)],
                "isn't a database whose export failed",
            ),
            (
                vec![entry("nosuch", CorruptDbAction::Exclude)],
                "isn't a database whose export failed",
            ),
            (
                vec![
                    entry("shop", CorruptDbAction::Exclude),
                    entry("shop", CorruptDbAction::Repair),
                ],
                "two choices",
            ),
            // One bad entry stops the whole request, the good one included.
            (
                vec![
                    entry("shop", CorruptDbAction::Exclude),
                    entry("big", CorruptDbAction::Exclude),
                ],
                "didn't fail because of table corruption",
            ),
        ] {
            let refused = resolve_failed_exports_with(
                &f.work,
                actions,
                Some(&authorization(&f)),
                &Secrets::default(),
                &fake,
            )
            .unwrap_err()
            .to_string();
            assert!(
                refused.contains(needle) && refused.contains("Nothing was changed"),
                "{refused}"
            );
        }
        let run = existing_run(&f.work).unwrap();
        assert!(run.confirmed_corrupt_exclusions.is_empty());
        assert_eq!(
            run.record(PrepareTask::BackupDatabases).status,
            TaskStatus::Failed
        );
        assert!(fake.asked.borrow().is_empty());

        // Leaving one as it is needs no corruption signature.
        resolve_failed_exports_with(
            &f.work,
            vec![entry("big", CorruptDbAction::LeaveFailing)],
            None,
            &Secrets::default(),
            &fake,
        )
        .unwrap();
    }

    #[test]
    fn choices_are_refused_while_preparing_and_once_the_upgrade_has_started() {
        let f = fixture("state");
        let fake = repairer(&[]);
        let mut run = existing_run(&f.work).unwrap();
        run.state = RunState::ReadyForReview;
        save_run(&mut run).unwrap();
        let refused = resolve_failed_exports_with(
            &f.work,
            vec![entry("shop", CorruptDbAction::Exclude)],
            None,
            &Secrets::default(),
            &fake,
        )
        .unwrap_err()
        .to_string();
        assert!(refused.contains("nothing to decide"), "{refused}");
        assert!(existing_run(&f.work)
            .unwrap()
            .confirmed_corrupt_exclusions
            .is_empty());
    }
}
