//! Failed SQL exports of one MariaDB preparation. Decisions never apply to
//! another install or a newer preparation, and only recorded corruption or a
//! table needing a rebuild (error 1707) can be acted on or excluded. The fresh
//! backup still has to verify before production stops.
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::prepare::{self, PreparedMarker};
use crate::autopilot::failed_exports::{choice_mismatch, record_rebuild, record_repair};
use crate::autopilot::{FailedExport, FailedExportsView, Repairer, ResolveReport};
use crate::cutover_wizard::{CorruptDbAction, CorruptDbActionEntry, ProductionAuthorization};
use crate::error::{MigrateError, Result};
use crate::manifest::{BackupManifest, BackupScope};

const STATE_FILE: &str = "mariadb-failed-exports.json";

#[derive(Serialize, Deserialize)]
pub(crate) struct Decisions {
    root: PathBuf,
    version: String,
    prepared_at: DateTime<Utc>,
    pub backup_dir: PathBuf,
    pub excluded: Vec<String>,
}

impl Decisions {
    fn save(&self, work: &Path) -> Result<()> {
        crate::safety_io::atomic_write(&work.join(STATE_FILE), &serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

pub(crate) fn load(work: &Path, marker: &PreparedMarker) -> Result<Option<Decisions>> {
    let bytes = match std::fs::read(work.join(STATE_FILE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let state: Decisions = serde_json::from_slice(&bytes)?;
    if state.version != marker.version
        || state.prepared_at != marker.prepared_at
        || crate::safety_io::normalized(&state.root)?
            != crate::safety_io::normalized(&marker.install_root)?
    {
        return Ok(None);
    }
    if !crate::backup::backup_dir_within_work_root(work, &state.backup_dir)? {
        return Err(MigrateError::GateBlocked(
            "the failed-export backup is outside this work folder".into(),
        ));
    }
    Ok(Some(state))
}

pub(crate) fn record(
    work: &Path,
    marker: &PreparedMarker,
    backup_dir: PathBuf,
    excluded: Vec<String>,
) -> Result<()> {
    Decisions {
        root: marker.install_root.clone(),
        version: marker.version.clone(),
        prepared_at: marker.prepared_at,
        backup_dir,
        excluded,
    }
    .save(work)
}

fn marker(root: &Path, work: &Path, version: &str) -> Result<PreparedMarker> {
    let marker = prepare::load_marker(work, version)
        .ok_or_else(|| MigrateError::GateBlocked("prepare MariaDB first".into()))?;
    if crate::safety_io::normalized(root)? != crate::safety_io::normalized(&marker.install_root)? {
        return Err(MigrateError::GateBlocked(
            "this preparation belongs to another XAMPP folder".into(),
        ));
    }
    Ok(marker)
}

fn manifest(state: &Decisions) -> Result<BackupManifest> {
    let manifest = BackupManifest::load(&state.backup_dir).map_err(MigrateError::GateBlocked)?;
    if crate::safety_io::normalized(&manifest.xampp_root)?
        != crate::safety_io::normalized(&state.root)?
    {
        return Err(MigrateError::GateBlocked(
            "this backup belongs to another XAMPP folder".into(),
        ));
    }
    Ok(manifest)
}

pub fn failed_exports(
    root: &Path,
    work: &Path,
    version: &str,
) -> Result<Option<FailedExportsView>> {
    let marker = marker(root, work, version)?;
    let Some(state) = load(work, &marker)? else {
        return Ok(None);
    };
    let manifest = manifest(&state)?;
    let items = manifest
        .databases
        .iter()
        .filter(|d| {
            !d.success
                && !state
                    .excluded
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&d.name))
        })
        .map(|d| FailedExport::from_record(&d.name, d.error.as_deref()))
        .collect();
    Ok(Some(FailedExportsView {
        backup_dir: state.backup_dir,
        items,
        excluded: state.excluded,
    }))
}

/// Exact coverage plus exclusions explicitly chosen for this preparation.
/// A partial or arbitrarily selected backup never satisfies the switch.
pub(crate) fn covers(
    manifest: &BackupManifest,
    expected: &std::collections::BTreeSet<String>,
    excluded: &[String],
) -> bool {
    use std::collections::BTreeSet;
    if excluded.is_empty() {
        return manifest.scope == BackupScope::AllDatabases
            && manifest.is_complete()
            && super::switch::backup_covers_install(manifest, expected);
    }
    let key = |names: &[String]| {
        names
            .iter()
            .map(|n| n.to_ascii_lowercase())
            .collect::<BTreeSet<_>>()
    };
    let excluded = key(excluded);
    let expected = expected
        .iter()
        .map(|n| n.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let backed = manifest
        .databases
        .iter()
        .filter(|d| d.success)
        .map(|d| d.name.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    manifest.scope == BackupScope::FullExceptConfirmedCorrupt
        && manifest.is_complete()
        && key(&manifest.excluded_databases) == excluded
        && excluded.is_subset(&expected)
        && backed.is_disjoint(&excluded)
        && backed.union(&excluded).cloned().collect::<BTreeSet<_>>() == expected
}

pub struct ResolveOptions<'a> {
    pub root: &'a Path,
    pub work: &'a Path,
    pub version: &'a str,
    /// Reject a screen left open while another attempt replaced its backup.
    pub backup_dir: &'a Path,
    pub authorization: Option<&'a ProductionAuthorization>,
    pub password: Option<&'a str>,
}

pub fn resolve_with(
    opts: ResolveOptions<'_>,
    actions: Vec<CorruptDbActionEntry>,
    repairer: &dyn Repairer,
) -> Result<ResolveReport> {
    crate::safety_io::require_supported_paths(opts.root, opts.work)?;
    let _production = crate::safety_io::operation_lock(opts.root)?;
    let _work = crate::work_root_guard::assert_independent_work_root_access(
        opts.work,
        "resolve MariaDB backup failures",
    )?;
    crate::safety_io::separate(opts.root, opts.work)?;
    crate::component_swap::ensure_no_component_update_open(opts.work)?;
    crate::component_swap::ensure_no_full_upgrade_open(opts.work)?;
    crate::phpmyadmin_update::storage_repair::ensure_no_pending(opts.work)?;
    if let Some(session) = crate::cutover_wizard::checked_session(opts.work)? {
        if crate::cutover_wizard::recovery_pending(&session)? {
            return Err(MigrateError::GateBlocked(
                "recover the pending upgrade before resolving failed exports".into(),
            ));
        }
    }
    if super::tablespaces::open_repair(opts.work)?.is_some() {
        return Err(MigrateError::GateBlocked(
            "recover the tablespace repair first".into(),
        ));
    }
    let marker = marker(opts.root, opts.work, opts.version)?;
    let mut state = load(opts.work, &marker)?.ok_or_else(|| {
        MigrateError::GateBlocked("retry the switch to record its backup failures first".into())
    })?;
    if state.backup_dir != opts.backup_dir {
        return Err(MigrateError::GateBlocked(
            "the backup changed; reload the failed exports before choosing".into(),
        ));
    }
    let manifest = manifest(&state)?;
    // Validate every choice before any repair or saved exclusion.
    let mut chosen = Vec::new();
    for entry in actions {
        let item = manifest
            .databases
            .iter()
            .find(|d| !d.success && d.name.eq_ignore_ascii_case(&entry.name))
            .ok_or_else(|| {
                MigrateError::GateBlocked(format!(
                    "{} isn't a failed export in this backup",
                    entry.name
                ))
            })?;
        if let Some(why) = choice_mismatch(
            &FailedExport::from_record(&item.name, item.error.as_deref()),
            entry.action,
        ) {
            return Err(MigrateError::GateBlocked(why));
        }
        if chosen
            .iter()
            .any(|e: &CorruptDbActionEntry| e.name.eq_ignore_ascii_case(&item.name))
        {
            return Err(MigrateError::GateBlocked(format!(
                "{} was given two choices",
                item.name
            )));
        }
        chosen.push(CorruptDbActionEntry {
            name: item.name.clone(),
            ..entry
        });
    }
    let repairing = chosen.iter().any(|e| e.action.changes_production());
    if repairing
        && !opts
            .authorization
            .is_some_and(|a| a.covers_install_root(opts.root))
    {
        return Err(MigrateError::GateBlocked(
            "repairing or rebuilding needs administrator rights and the XAMPP folder typed to confirm"
                .into(),
        ));
    }
    if repairing {
        crate::install_registry::claim(
            opts.root,
            opts.work,
            crate::install_registry::Scope::Upgrade,
        )?;
    } else {
        crate::install_registry::ensure_no_other_open_work(
            opts.root,
            opts.work,
            crate::install_registry::Scope::Upgrade,
        )?;
    }
    let mut report = ResolveReport::default();
    for entry in chosen {
        match entry.action {
            CorruptDbAction::Repair => record_repair(
                &mut report,
                repairer,
                opts.root,
                opts.work,
                &entry.name,
                opts.password,
                entry.allow_unverified_server,
            )?,
            CorruptDbAction::Rebuild => record_rebuild(
                &mut report,
                repairer,
                opts.root,
                opts.work,
                &entry.name,
                opts.password,
                entry.allow_unverified_server,
            )?,
            CorruptDbAction::Exclude => {
                if !state
                    .excluded
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&entry.name))
                {
                    state.excluded.push(entry.name.clone());
                }
                report.excluded.push(entry.name);
            }
            CorruptDbAction::LeaveFailing => {}
        }
    }
    state.save(opts.work)?;
    crate::diagnostics::record(
        "failed_exports_resolved",
        "mariadb",
        &format!(
            "repaired {}, still broken {}, rebuilt {}, still need rebuild {}, excluded {}, safety copies {}",
            report.repaired.len(),
            report.still_broken.len(),
            report.rebuilt.len(),
            report.still_need_rebuild.len(),
            report.excluded.len(),
            report.safety_copies.len()
        ),
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cutover_wizard::Attempt;
    use crate::manifest::DatabaseExportRecord;
    use std::cell::RefCell;

    struct Fixture {
        base: PathBuf,
        root: PathBuf,
        work: PathBuf,
        backup: PathBuf,
        marker: PreparedMarker,
    }
    impl Fixture {
        fn new() -> Self {
            let base = std::env::temp_dir()
                .join(format!("mdb-failed-exports-{:016x}", rand::random::<u64>()));
            let root = base.join("xampp");
            let work = base.join("work");
            let backup = work.join("backups/failed");
            std::fs::create_dir_all(&root).unwrap();
            let marker = PreparedMarker {
                rehearsal_safety_version: prepare::REHEARSAL_SAFETY_VERSION,
                version: "10.11.19".into(),
                from_version: "10.4.32".into(),
                install_root: root.clone(),
                prepared_dir: work.join("prepared"),
                source_my_ini_sha256: String::new(),
                inventory_file: work.join("inventory"),
                ini_changes: vec![],
                carried_over: vec![],
                carried_source_hashes: Some(Default::default()),
                rehearsal: Default::default(),
                estimated_downtime_seconds: 0,
                ready: true,
                findings: vec![],
                prepared_at: Utc::now(),
            };
            std::fs::create_dir_all(
                prepare::marker_path(&work, &marker.version)
                    .parent()
                    .unwrap(),
            )
            .unwrap();
            std::fs::write(
                prepare::marker_path(&work, &marker.version),
                serde_json::to_vec(&marker).unwrap(),
            )
            .unwrap();
            let mut manifest: BackupManifest =
                serde_json::from_str(crate::backup::EMPTY_MANIFEST_FOR_TESTS).unwrap();
            manifest.xampp_root = root.clone();
            manifest.file_copy = None;
            manifest.databases = vec![
                export(
                    "shop",
                    Some("Table 'shop.orders' doesn't exist in engine (1932)"),
                ),
                export("big", Some("not enough free space")),
                export("mysql", None),
            ];
            manifest.save(&backup).unwrap();
            record(&work, &marker, backup.clone(), vec![]).unwrap();
            Self {
                base,
                root,
                work,
                backup,
                marker,
            }
        }
        fn opts<'a>(&'a self, auth: Option<&'a ProductionAuthorization>) -> ResolveOptions<'a> {
            ResolveOptions {
                root: &self.root,
                work: &self.work,
                version: &self.marker.version,
                backup_dir: &self.backup,
                authorization: auth,
                password: Some("secret"),
            }
        }
        fn bytes(&self) -> Vec<u8> {
            std::fs::read(self.work.join(STATE_FILE)).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }
    fn export(name: &str, error: Option<&str>) -> DatabaseExportRecord {
        DatabaseExportRecord {
            name: name.into(),
            sql_file: "sql/db.sql".into(),
            bytes: 0,
            sha256: String::new(),
            success: error.is_none(),
            error: error.map(str::to_owned),
        }
    }
    fn action(name: &str, action: CorruptDbAction) -> CorruptDbActionEntry {
        CorruptDbActionEntry {
            name: name.into(),
            action,
            allow_unverified_server: false,
        }
    }
    #[derive(Default)]
    struct Repair(RefCell<Vec<String>>);
    impl Repairer for Repair {
        fn repair(
            &self,
            _: &Path,
            work: &Path,
            database: &str,
            password: Option<&str>,
            _: bool,
        ) -> Attempt<Option<String>> {
            assert_eq!(password, Some("secret"));
            self.0.borrow_mut().push(database.into());
            Attempt {
                safety_copy: Some(work.join("copy").join(database)),
                result: Ok(Some("InnoDB still damaged".into())),
            }
        }

        fn rebuild(
            &self,
            _: &Path,
            work: &Path,
            database: &str,
            password: Option<&str>,
            _: bool,
        ) -> Attempt<std::result::Result<String, String>> {
            assert_eq!(password, Some("secret"));
            self.0.borrow_mut().push(format!("rebuild {database}"));
            Attempt {
                safety_copy: Some(work.join("copy").join(database)),
                result: Ok(Ok("rebuilt trip_comments".into())),
            }
        }
    }

    #[test]
    fn a_1707_export_offers_a_rebuild_on_the_mariadb_update_too() {
        let f = Fixture::new();
        let mut manifest = BackupManifest::load(&f.backup).unwrap();
        manifest.databases.push(export(
            "work_db",
            Some("mysqldump: Got error: 1707: Table rebuild required. Please do \"ALTER TABLE `work_db`.`trip_comments` FORCE\""),
        ));
        manifest.save(&f.backup).unwrap();
        let view = failed_exports(&f.root, &f.work, &f.marker.version)
            .unwrap()
            .unwrap();
        let item = view.items.iter().find(|i| i.name == "work_db").unwrap();
        assert_eq!(item.fix, crate::cutover_wizard::ExportFix::Rebuild);
        assert_eq!(item.tables, ["trip_comments"]);

        let repair = Repair::default();
        let before = f.bytes();
        for actions in [
            vec![action("work_db", CorruptDbAction::Rebuild)],
            vec![action("work_db", CorruptDbAction::Repair)],
            vec![action("shop", CorruptDbAction::Rebuild)],
        ] {
            let auth = ProductionAuthorization::granted_for_install_for_test(&f.root);
            let needs_auth =
                actions[0].action == CorruptDbAction::Rebuild && actions[0].name == "work_db";
            let opts = if needs_auth {
                f.opts(None)
            } else {
                f.opts(Some(&auth))
            };
            assert!(resolve_with(opts, actions, &repair).is_err());
            assert_eq!(f.bytes(), before);
        }
        assert!(repair.0.borrow().is_empty());
        let auth = ProductionAuthorization::granted_for_install_for_test(&f.root);
        let report = resolve_with(
            f.opts(Some(&auth)),
            vec![action("work_db", CorruptDbAction::Rebuild)],
            &repair,
        )
        .unwrap();
        assert_eq!(*repair.0.borrow(), ["rebuild work_db"]);
        assert_eq!(report.rebuilt, ["work_db (rebuilt trip_comments)"]);
    }

    #[test]
    fn displays_recorded_errors_and_only_corruption_can_be_excluded() {
        let f = Fixture::new();
        let view = failed_exports(&f.root, &f.work, &f.marker.version)
            .unwrap()
            .unwrap();
        assert_eq!(view.items.len(), 2);
        assert!(view.items[0].can_repair);
        assert!(!view.items[1].can_repair);
        let before = f.bytes();
        let repair = Repair::default();
        for actions in [
            vec![
                action("shop", CorruptDbAction::Exclude),
                action("big", CorruptDbAction::Exclude),
            ],
            vec![action("mysql", CorruptDbAction::Exclude)],
            vec![
                action("shop", CorruptDbAction::Exclude),
                action("SHOP", CorruptDbAction::Repair),
            ],
        ] {
            assert!(resolve_with(f.opts(None), actions, &repair).is_err());
            assert_eq!(f.bytes(), before);
        }
        assert!(repair.0.borrow().is_empty());
        let report = resolve_with(
            f.opts(None),
            vec![action("SHOP", CorruptDbAction::Exclude)],
            &repair,
        )
        .unwrap();
        assert_eq!(report.excluded, ["shop"]);
        let view = failed_exports(&f.root, &f.work, &f.marker.version)
            .unwrap()
            .unwrap();
        assert_eq!(view.excluded, ["shop"]);
        assert_eq!(view.items.len(), 1);
        assert_eq!(view.items[0].name, "big");
    }

    #[test]
    fn repair_needs_install_authorization_and_reports_remaining_damage() {
        let f = Fixture::new();
        let repair = Repair::default();
        assert!(resolve_with(
            f.opts(None),
            vec![action("shop", CorruptDbAction::Repair)],
            &repair
        )
        .is_err());
        let wrong = ProductionAuthorization::granted_for_install_for_test(&f.work);
        assert!(resolve_with(
            f.opts(Some(&wrong)),
            vec![action("shop", CorruptDbAction::Repair)],
            &repair
        )
        .is_err());
        assert!(repair.0.borrow().is_empty());
        let auth = ProductionAuthorization::granted_for_install_for_test(&f.root);
        let report = resolve_with(
            f.opts(Some(&auth)),
            vec![action("shop", CorruptDbAction::Repair)],
            &repair,
        )
        .unwrap();
        assert_eq!(*repair.0.borrow(), ["shop"]);
        assert!(report.repaired.is_empty());
        assert!(report.still_broken[0].contains("InnoDB still damaged"));
        assert_eq!(report.safety_copies.len(), 1, "{:?}", report.safety_copies);
        assert!(report.safety_copies[0].starts_with("shop: "));
        assert!(load(&f.work, &f.marker)
            .unwrap()
            .unwrap()
            .excluded
            .is_empty());
    }

    #[test]
    fn stale_preparation_backup_and_foreign_install_cannot_supply_choices() {
        let mut f = Fixture::new();
        let repair = Repair::default();
        let before = f.bytes();
        let stale = f.work.join("backups/older");
        let mut opts = f.opts(None);
        opts.backup_dir = &stale;
        assert!(resolve_with(
            opts,
            vec![action("shop", CorruptDbAction::Exclude)],
            &repair
        )
        .is_err());
        assert_eq!(f.bytes(), before);
        f.marker.prepared_at += chrono::Duration::seconds(1);
        assert!(load(&f.work, &f.marker).unwrap().is_none());
        f.marker.prepared_at -= chrono::Duration::seconds(1);
        f.marker.install_root = f.work.clone();
        assert!(load(&f.work, &f.marker).unwrap().is_none());
    }

    #[test]
    fn recovery_and_concurrent_operations_block_choices_without_writes() {
        let f = Fixture::new();
        let before = f.bytes();
        std::fs::write(
            f.work.join(super::super::switch::JOURNAL_FILE),
            br#"{"step":"started"}"#,
        )
        .unwrap();
        assert!(resolve_with(
            f.opts(None),
            vec![action("shop", CorruptDbAction::Exclude)],
            &Repair::default()
        )
        .is_err());
        assert_eq!(f.bytes(), before);
        std::fs::remove_file(f.work.join(super::super::switch::JOURNAL_FILE)).unwrap();
        let _lock = crate::safety_io::operation_lock(&f.root).unwrap();
        let root = f.root.clone();
        let work = f.work.clone();
        let backup = f.backup.clone();
        let error = std::thread::spawn(move || {
            resolve_with(
                ResolveOptions {
                    root: &root,
                    work: &work,
                    version: "10.11.19",
                    backup_dir: &backup,
                    authorization: None,
                    password: None,
                },
                vec![action("shop", CorruptDbAction::Exclude)],
                &Repair::default(),
            )
            .unwrap_err()
            .to_string()
        })
        .join()
        .unwrap();
        assert!(error.contains("owns this folder"), "{error}");
        assert_eq!(f.bytes(), before);
    }

    #[test]
    fn coverage_requires_exact_confirmed_exclusions_and_every_other_database() {
        let f = Fixture::new();
        let mut manifest = BackupManifest::load(&f.backup).unwrap();
        let expected = ["shop".to_owned(), "mysql".to_owned()]
            .into_iter()
            .collect();
        manifest.databases = vec![export("mysql", None)];
        manifest.excluded_databases = vec!["shop".into()];
        manifest.scope = BackupScope::FullExceptConfirmedCorrupt;
        assert!(covers(&manifest, &expected, &["SHOP".into()]));
        assert!(!covers(&manifest, &expected, &[]));
        assert!(!covers(
            &manifest,
            &expected,
            &["shop".into(), "big".into()]
        ));
        manifest.scope = BackupScope::SelectedDatabases;
        assert!(!covers(&manifest, &expected, &["shop".into()]));
        manifest.scope = BackupScope::FullExceptConfirmedCorrupt;
        manifest.databases.clear();
        assert!(!covers(&manifest, &expected, &["shop".into()]));
    }
}
