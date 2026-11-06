//! Restart responsibility for a maintenance window before any tree swap.
use super::{CutoverWizardSession, StepOutcome, StepRecord, WizardStepId};
use crate::{discover::ServiceInfo, MigrateError, Result};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, time::Duration};

#[derive(Serialize, Deserialize)]
struct Service {
    name: String,
    image_path: String,
    was_running: bool,
}

#[derive(Serialize, Deserialize)]
struct Recovery {
    schema_version: u32,
    session_created_at: chrono::DateTime<chrono::Utc>,
    production_root: PathBuf,
    directory_id: String,
    runtime_binding: String,
    services: Vec<Service>,
    restarted: bool,
    #[serde(default)]
    legacy: bool,
}

fn path(session: &CutoverWizardSession) -> PathBuf {
    session
        .work_root
        .join("cutover-wizard/stopped-production.json")
}

fn load(session: &CutoverWizardSession) -> Result<Option<Recovery>> {
    let record: Option<Recovery> = crate::safety_io::read_optional_json(&path(session))?;
    if let Some(record) = &record {
        if record.schema_version != 1
            || record.services.len() != 2
            || record.services[0].name == record.services[1].name
            || (!record.restarted
                && (record.session_created_at != session.created_at
                    || record.production_root
                        != crate::safety_io::normalized(&session.production_root)?))
        {
            return Err(MigrateError::GateBlocked("production stop recovery record does not match this session; preserve it and recover the stopped services before continuing".into()));
        }
    }
    Ok(record)
}

pub(crate) fn pending(session: &CutoverWizardSession) -> Result<bool> {
    if let Some(record) = load(session)? {
        return Ok(!record.restarted);
    }
    // Sessions created before the durable record was introduced still need
    // attention after a completed stop, including a failed snapshot/promote.
    let stop = super::session::last_completed_at(session, WizardStepId::StopProductionServices);
    let resumed = [
        WizardStepId::StartProductionServices,
        WizardStepId::RollbackProduction,
    ]
    .into_iter()
    .filter_map(|step| super::session::last_completed_at(session, step))
    .max();
    Ok(stop.is_some_and(|stop| resumed.is_none_or(|start| stop > start)))
}

fn capture(
    session: &CutoverWizardSession,
    names: &(String, String),
    all: &[ServiceInfo],
    legacy: bool,
) -> Result<Recovery> {
    if crate::services::resolve_services_from_list(all, &session.production_root)? != *names {
        return Err(MigrateError::GateBlocked(
            "production service ownership changed; nothing was stopped or restarted".into(),
        ));
    }
    let mut services = Vec::new();
    // MariaDB first on recovery. Keep intentionally stopped services stopped.
    for name in [&names.1, &names.0] {
        let info = all
            .iter()
            .find(|info| &info.name == name)
            .ok_or_else(|| MigrateError::GateBlocked("production service disappeared".into()))?;
        let running = match info.state.to_ascii_lowercase().as_str() {
            "running" => true,
            "stopped" => false,
            state => {
                return Err(MigrateError::GateBlocked(format!(
                "{} is {state}; wait for RUNNING or STOPPED before continuing; nothing was stopped",
                info.name
            )))
            }
        };
        services.push(Service {
            name: info.name.clone(),
            image_path: info.image_path.clone(),
            was_running: legacy || running,
        });
    }
    Ok(Recovery {
        schema_version: 1,
        session_created_at: session.created_at,
        production_root: crate::safety_io::normalized(&session.production_root)?,
        directory_id: crate::safety_io::directory_id(&session.production_root)?,
        runtime_binding: runtime_binding(session)?,
        services,
        restarted: false,
        legacy,
    })
}

fn runtime_binding(session: &CutoverWizardSession) -> Result<String> {
    let hashes: std::io::Result<Vec<_>> = [
        "apache/bin/httpd.exe",
        "apache/conf/httpd.conf",
        "mysql/bin/mysqld.exe",
        "mysql/bin/my.ini",
    ]
    .into_iter()
    .map(|relative| crate::hash::sha256_file(&session.production_root.join(relative)))
    .collect();
    Ok(crate::hash::sha256_bytes(&serde_json::to_vec(&hashes?)?))
}

fn save(session: &CutoverWizardSession, record: &Recovery) -> Result<()> {
    crate::safety_io::atomic_write(&path(session), &serde_json::to_vec_pretty(record)?)?;
    Ok(())
}

/// Must finish before the first stop request; retry retains the original state.
pub(crate) fn begin(
    session: &CutoverWizardSession,
    names: &(String, String),
    all: &[ServiceInfo],
) -> Result<()> {
    if let Some(record) = load(session)?.filter(|record| !record.restarted) {
        if crate::safety_io::directory_id(&session.production_root)? != record.directory_id
            || runtime_binding(session)? != record.runtime_binding
            || record.services.iter().any(|service| {
                (service.name != names.0 && service.name != names.1)
                    || !all.iter().any(|info| {
                        info.name == service.name && info.image_path == service.image_path
                    })
            })
        {
            return Err(MigrateError::GateBlocked("production or its services changed during the maintenance window; recover the original stop before continuing".into()));
        }
        return Ok(());
    }
    save(session, &capture(session, names, all, false)?)
}

/// The services that were running when this window's stop began, from its
/// record; `None` when there is no record (an older session), in which case
/// callers start both as before.
pub(crate) fn originally_running(session: &CutoverWizardSession) -> Result<Option<Vec<String>>> {
    Ok(load(session)?
        .filter(|record| !record.legacy)
        .map(|record| {
            record
                .services
                .into_iter()
                .filter(|service| service.was_running)
                .map(|service| service.name)
                .collect()
        }))
}

/// Starts on a promoted/restored tree also discharge the original stop's duty.
pub(crate) fn finish(session: &CutoverWizardSession) -> Result<()> {
    if let Some(mut record) = load(session)? {
        record.restarted = true;
        save(session, &record)?;
    }
    Ok(())
}

pub(crate) fn invalidate_window(session: &mut CutoverWizardSession) -> Result<()> {
    for step in [
        WizardStepId::StopProductionServices,
        WizardStepId::ColdDbSnapshot,
    ] {
        session.history.push(StepRecord {
            step, outcome: StepOutcome::Failed, at: chrono::Utc::now(),
            summary: "Maintenance window abandoned; capture a fresh baseline, stop and snapshot before promoting".into(),
            report_path: None,
        });
    }
    session.current_step = WizardStepId::CaptureHealthBaseline;
    super::save_session(session)
}

pub(crate) fn restart_original_with(
    session: &mut CutoverWizardSession,
    names: &(String, String),
    all: &[ServiceInfo],
    mut start: impl FnMut(&str, Duration) -> Result<()>,
) -> Result<bool> {
    let mut record = match load(session)?.filter(|record| !record.restarted) {
        Some(record) => record,
        None => {
            // An explicit recovery action for a legacy stop restarts both
            // services, since its pre-stop state was not saved.
            let record = capture(session, names, all, true)?;
            save(session, &record)?;
            record
        }
    };
    if crate::safety_io::directory_id(&session.production_root)? != record.directory_id {
        return Err(MigrateError::GateBlocked("production directory changed after the stop; automatic restart of the original install was refused; inspect the recovery record".into()));
    }
    if runtime_binding(session)? != record.runtime_binding {
        return Err(MigrateError::GateBlocked("production programs or configuration changed after the stop; restart was refused. Restore the recorded runtime before retrying recovery".into()));
    }
    for service in &record.services {
        if (service.name != names.0 && service.name != names.1)
            || !all
                .iter()
                .any(|info| info.name == service.name && info.image_path == service.image_path)
        {
            return Err(MigrateError::GateBlocked("production service configuration changed after the stop; restore it before retrying recovery".into()));
        }
    }
    // Invalidate the snapshot durably BEFORE production can take fresh writes.
    invalidate_window(session)?;
    for service in record.services.iter().filter(|service| service.was_running) {
        start(&service.name, Duration::from_secs(300)).map_err(|e| MigrateError::GateBlocked(format!(
            "the original XAMPP files are unchanged, but {} could not be confirmed running ({e}); services may still be stopped. Retry Start production again / Rollback production to finish recovery", service.name
        )))?;
    }
    record.restarted = true;
    save(session, &record)?;
    Ok(record.legacy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (
        PathBuf,
        CutoverWizardSession,
        Vec<ServiceInfo>,
        (String, String),
    ) {
        let base = std::env::temp_dir().join(format!(
            "xampp-stop-recovery-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("production");
        for dir in [
            "apache/bin",
            "apache/conf",
            "mysql/bin",
            "mysql/data",
            "htdocs",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            "apache/bin/httpd.exe",
            "apache/conf/httpd.conf",
            "mysql/bin/mysqld.exe",
            "mysql/bin/my.ini",
        ] {
            std::fs::write(root.join(file), "synthetic runtime").unwrap();
        }
        std::fs::write(root.join("mysql/data/ibdata1"), "original rows").unwrap();
        let session = super::super::start_session(
            base.join("work"),
            root.clone(),
            "8.2.12".into(),
            base.join("rollback"),
            false,
        )
        .unwrap();
        let names = ("fixture-apache".to_owned(), "fixture-mysql".to_owned());
        let infos = vec![
            ServiceInfo {
                name: names.0.clone(),
                state: "running".into(),
                image_path: format!(
                    "\"{}\" --service",
                    root.join("apache/bin/httpd.exe").display()
                ),
            },
            ServiceInfo {
                name: names.1.clone(),
                state: "running".into(),
                image_path: format!(
                    "\"{}\" --service",
                    root.join("mysql/bin/mysqld.exe").display()
                ),
            },
        ];
        (base, session, infos, names)
    }

    #[test]
    fn the_services_running_before_the_stop_are_the_ones_to_start_again() {
        let (base, session, mut infos, names) = fixture();
        assert_eq!(originally_running(&session).unwrap(), None, "no record yet");
        infos[0].state = "stopped".into(); // Apache was stopped on purpose.
        begin(&session, &names, &infos).unwrap();
        assert_eq!(
            originally_running(&session).unwrap(),
            Some(vec![names.1.clone()])
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn stop_intent_survives_a_crash_before_the_stop_checkpoint_and_restart_failure() {
        let (base, mut session, mut infos, names) = fixture();
        let original =
            crate::file_inventory::FileInventory::capture(&session.production_root).unwrap();
        begin(&session, &names, &infos).unwrap();
        let loaded = super::super::checked_session(&session.work_root)
            .unwrap()
            .unwrap();
        assert!(pending(&loaded).unwrap() && super::super::recovery_pending(&loaded).unwrap());
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&session.work_root).is_err());
        assert!(super::super::steps::production_stop_pending(&loaded).unwrap());
        for info in &mut infos {
            info.state = "stopped".into();
        }
        // A retry must keep the pre-stop RUNNING state, not replace it with STOPPED.
        begin(&session, &names, &infos).unwrap();
        let mut calls = Vec::new();
        let error = restart_original_with(&mut session, &names, &infos, |name, _| {
            calls.push(name.to_owned());
            Err(MigrateError::Other("start refused".into()))
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("services may still be stopped"), "{error}");
        assert_eq!(calls.as_slice(), std::slice::from_ref(&names.1));
        assert!(pending(&session).unwrap());
        session = super::super::checked_session(&session.work_root)
            .unwrap()
            .unwrap();
        calls.clear();
        restart_original_with(&mut session, &names, &infos, |name, _| {
            calls.push(name.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, [names.1, names.0]);
        assert!(!pending(&session).unwrap() && !super::super::recovery_pending(&session).unwrap());
        crate::component_swap::ensure_no_full_upgrade_open(&session.work_root).unwrap();
        assert_eq!(session.current_step, WizardStepId::CaptureHealthBaseline);
        original.verify(&session.production_root).unwrap();
        assert!(!super::super::step_completed(
            &session,
            WizardStepId::ColdDbSnapshot
        ));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn recovery_preserves_intentionally_stopped_services_and_invalidates_an_old_snapshot() {
        let (base, mut session, mut infos, names) = fixture();
        infos[0].state = "stopped".into();
        for step in [
            WizardStepId::StopProductionServices,
            WizardStepId::ColdDbSnapshot,
        ] {
            super::super::session::record_step(
                &mut session,
                step,
                StepOutcome::Completed,
                "completed".into(),
                None,
            )
            .unwrap();
        }
        begin(&session, &names, &infos).unwrap();
        let mut calls = Vec::new();
        restart_original_with(&mut session, &names, &infos, |name, _| {
            calls.push(name.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, [names.1]);
        for step in [
            WizardStepId::StopProductionServices,
            WizardStepId::ColdDbSnapshot,
        ] {
            assert!(!super::super::step_completed(&session, step));
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn changed_install_identity_or_service_configuration_blocks_recovery_without_starting() {
        for changed in ["directory", "service", "program", "config"] {
            let (base, mut session, mut infos, names) = fixture();
            begin(&session, &names, &infos).unwrap();
            if changed == "directory" {
                std::fs::rename(&session.production_root, base.join("retained-original")).unwrap();
                std::fs::create_dir_all(&session.production_root).unwrap();
            } else if changed == "service" {
                infos[1].image_path.push_str(" --different-options");
            } else if changed == "program" {
                std::fs::write(
                    session.production_root.join("mysql/bin/mysqld.exe"),
                    "different server",
                )
                .unwrap();
            } else {
                std::fs::write(
                    session.production_root.join("mysql/bin/my.ini"),
                    "different config",
                )
                .unwrap();
            }
            assert!(begin(&session, &names, &infos).is_err());
            let mut calls = 0;
            assert!(restart_original_with(&mut session, &names, &infos, |_, _| {
                calls += 1;
                Ok(())
            })
            .is_err());
            assert_eq!(calls, 0);
            assert!(pending(&session).unwrap());
            std::fs::remove_dir_all(base).unwrap();
        }
    }

    #[test]
    fn pending_service_states_and_unwritable_intent_refuse_before_a_stop_can_begin() {
        let (base, session, mut infos, names) = fixture();
        infos[0].state = "start pending".into();
        assert!(begin(&session, &names, &infos).is_err());
        assert!(!path(&session).exists());
        infos[0].state = "running".into();
        std::fs::create_dir_all(path(&session)).unwrap();
        assert!(begin(&session, &names, &infos).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn legacy_stops_are_discovered_and_explicit_recovery_records_the_unknown_prior_state() {
        let (base, mut session, mut infos, names) = fixture();
        super::super::session::record_step(
            &mut session,
            WizardStepId::StopProductionServices,
            StepOutcome::Completed,
            "legacy stop".into(),
            None,
        )
        .unwrap();
        assert!(pending(&session).unwrap());
        for info in &mut infos {
            info.state = "stopped".into();
        }
        let mut calls = Vec::new();
        let legacy = restart_original_with(&mut session, &names, &infos, |name, _| {
            calls.push(name.to_owned());
            Ok(())
        })
        .unwrap();
        assert!(legacy);
        assert_eq!(calls, [names.1, names.0]);
        assert!(!pending(&session).unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn restart_checkpoint_lock_keeps_recovery_pending_after_confirmed_service_starts() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        let (base, mut session, infos, names) = fixture();
        begin(&session, &names, &infos).unwrap();
        let tracking = path(&session);
        let mut held = None;
        let mut calls = Vec::new();
        let result = restart_original_with(&mut session, &names, &infos, |name, _| {
            calls.push(name.to_owned());
            if name == names.0 {
                held = Some(
                    std::fs::OpenOptions::new()
                        .read(true)
                        .share_mode(FILE_SHARE_READ)
                        .open(&tracking)?,
                );
            }
            Ok(())
        });
        assert!(
            result.is_err(),
            "a locked final checkpoint cannot be reported complete"
        );
        assert_eq!(calls, [names.1.clone(), names.0.clone()]);
        assert!(pending(&session).unwrap());
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&session.work_root).is_err());
        drop(held);
        session = super::super::checked_session(&session.work_root)
            .unwrap()
            .unwrap();
        restart_original_with(&mut session, &names, &infos, |_, _| Ok(())).unwrap();
        assert!(!pending(&session).unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }
}
