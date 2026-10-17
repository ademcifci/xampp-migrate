use serde_json::json;
use std::path::PathBuf;

use crate::cutover_wizard::{
    ensure_session, load_session, run_step_locked, start_session, write_default_profile, WizardContext,
    WizardStepId,
};
use crate::error::{MigrateError, Result};
use crate::stage::staged_xampp_root;

use super::prepare::{PrepareExecutor, PrepareTask, TaskResult};
use super::run::{AutopilotRun, DowntimeEstimate, Secrets};

/// Fixed allowance for stopping and starting both services.
const SERVICE_STOP_START_SECS: u64 = 90;

/// Runs each task with the same library calls the GUI and CLI use.
pub struct RealExecutor;

fn done(message: impl Into<String>, output: serde_json::Value) -> Result<TaskResult> {
    Ok(TaskResult {
        message: message.into(),
        output,
        skipped: false,
    })
}

fn io(e: std::io::Error) -> MigrateError {
    MigrateError::Other(e.to_string())
}

fn backup_dir(run: &AutopilotRun) -> Result<PathBuf> {
    run.output_of(PrepareTask::Backup)["backup_dir"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| MigrateError::Other("backup task has no recorded backup folder".into()))
}

fn preview_dir(run: &AutopilotRun) -> PathBuf {
    run.inputs
        .work_root
        .join("cutover-wizard")
        .join("promotion-preview")
        .join(&run.inputs.staged_version)
}

/// Wizard steps run here never touch production (all work-root steps),
/// so no production access is granted.
fn wizard_step(run: &AutopilotRun, step: WizardStepId) -> Result<TaskResult> {
    let mut session = ensure_session(&run.inputs.work_root)?;
    let ctx = WizardContext {
        allow_production_writes: false,
        allow_production_reads: false,
        authorization: None,
    };
    let report = run_step_locked(&mut session, step, &ctx)?;
    done(report.summary.clone(), serde_json::to_value(&report)?)
}

impl PrepareExecutor for RealExecutor {
    fn execute(&self, task: PrepareTask, run: &AutopilotRun, secrets: &Secrets) -> Result<TaskResult> {
        let i = &run.inputs;
        let work = &i.work_root;
        let prod = &i.production_root;
        let version = &i.staged_version;
        let password = secrets
            .db_password
            .clone()
            .or_else(|| std::env::var("XAMPP_MIGRATE_DB_PASSWORD").ok());

        match task {
            PrepareTask::ResetTestStack => {
                // The isolated test DB and its data folder are this tool's
                // own scratch area. init refuses to reuse an existing data
                // folder, and it would hold an older backup's data anyway.
                crate::test_db::stop_test_database(work, version)?;
                crate::apache_smoke::stop_test_apache(work)?;
                if crate::test_db::isolated_test_db_is_running(work) {
                    return Err(MigrateError::GateBlocked(
                        "the isolated test MariaDB from an earlier run is still running and didn't stop".into(),
                    ));
                }
                let data = work.join("isolated-mariadb").join("data");
                let cleared = data.exists();
                if cleared {
                    if !crate::safety_io::normalized(&data)?.starts_with(crate::safety_io::normalized(work)?) {
                        return Err(MigrateError::GateBlocked("scratch database leaves work folder".into()));
                    }
                    std::fs::remove_dir_all(&data)?;
                }
                done(
                    if cleared { "Cleared the previous test database" } else { "Nothing to clear" },
                    json!({ "cleared": cleared }),
                )
            }
            PrepareTask::Audit => {
                let report = crate::audit::run_audit_with_password(Some(prod), work, password.as_deref()).map_err(io)?;
                let path = crate::audit::write_audit_report(&report, work).map_err(io)?;
                if !report.workflow.blockers.is_empty() {
                    return Err(MigrateError::GateBlocked(format!(
                        "audit found blockers: {}; see {}",
                        report.workflow.blockers.join("; "),
                        path.display()
                    )));
                }
                done(
                    format!("{} finding(s), no blockers", report.findings.len()),
                    json!({ "report_path": path }),
                )
            }
            PrepareTask::MigrationPlan => {
                let install = crate::discover::discover_with_password(Some(prod), password.as_deref())?;
                let plan = crate::plan::MigrationPlan::from_install(&install, work);
                let path = plan.save(work).map_err(io)?;
                done("Plan written", json!({ "plan_path": path }))
            }
            PrepareTask::Backup => {
                let manifest = crate::backup::run_backup(crate::backup::BackupOptions {
                    xampp_root: Some(prod.clone()),
                    work_root: work.clone(),
                    databases: i.databases.clone(),
                    exclude_databases: i.exclude_databases.clone(),
                    skip_file_copy: false,
                    db_password: password,
                })
                .map_err(io)?;
                let dir = crate::backup::latest_backup_dir(work)
                    .ok_or_else(|| MigrateError::Other("backup folder missing after backup".into()))?;
                let failed: Vec<&str> = manifest
                    .databases
                    .iter()
                    .filter(|d| !d.success)
                    .map(|d| d.name.as_str())
                    .collect();
                if !failed.is_empty() && !i.allow_partial_backup {
                    return Err(MigrateError::GateBlocked(format!(
                        "{} database export(s) failed ({}); see {}",
                        failed.len(),
                        failed.join(", "),
                        dir.display()
                    )));
                }
                done(
                    format!("{} database(s) exported, {} failed", manifest.databases.len() - failed.len(), failed.len()),
                    json!({ "backup_dir": dir, "failed_exports": failed }),
                )
            }
            PrepareTask::VerifyBackup => {
                let dir = backup_dir(run)?;
                let report = crate::verify::verify_backup(&dir);
                if !report.integrity_ok || (!report.errors.is_empty() && !i.allow_partial_backup) {
                    return Err(MigrateError::GateBlocked(format!(
                        "backup verification failed: {}",
                        report.errors.join("; ")
                    )));
                }
                done(report.summary.clone(), serde_json::to_value(&report)?)
            }
            PrepareTask::Stage => {
                let report = crate::stage::run_stage(crate::stage::StageOptions {
                    work_root: work.clone(),
                    version: version.clone(),
                    archive_path: i.archive_path.clone(),
                    backup_path: Some(backup_dir(run)?),
                    skip_backup_check: false,
                    allow_partial_backup: i.allow_partial_backup,
                    // A new run always starts from a clean extraction; a
                    // resumed run skips this task if it already finished.
                    force: true,
                })?;
                done(format!("Staged XAMPP {}", report.version), serde_json::to_value(&report)?)
            }
            PrepareTask::CompareInstalls => {
                let report = crate::prepare::run_prepare(crate::prepare::PrepareOptions {
                    source_root: prod.clone(),
                    work_root: work.clone(),
                    staged_version: version.clone(),
                    backup_path: Some(backup_dir(run)?),
                })?;
                done("Comparison report written", serde_json::to_value(&report)?)
            }
            PrepareTask::ConfigPackage => {
                let report = crate::config_pack::build_config_package(crate::config_pack::ConfigPackageOptions {
                    work_root: work.clone(),
                    staged_version: version.clone(),
                    target_xampp_root: prod.to_string_lossy().replace('\\', "/"),
                })?;
                let message = if report.warnings.is_empty() {
                    "Config package written".to_string()
                } else {
                    format!("Config package written with warnings: {}", report.warnings.join("; "))
                };
                done(message, serde_json::to_value(&report)?)
            }
            PrepareTask::IsolateTestStack => {
                let report = crate::isolate::run_isolate(work, version, prod)?;
                done("Test stack set up on 8080/3307", serde_json::to_value(&report)?)
            }
            PrepareTask::ValidateTestStack => {
                let report = crate::isolate::run_validate(work, version, prod)?;
                if !report.passed {
                    return Err(MigrateError::GateBlocked(format!(
                        "test stack validation failed: {}",
                        report.problems.join("; ")
                    )));
                }
                done("Test stack configuration valid", serde_json::to_value(&report)?)
            }
            PrepareTask::InitTestDb => {
                crate::test_db::stop_test_database(work, version)?;
                let report = crate::test_db::init_test_database(work, version, prod)?;
                done("Test database created", serde_json::to_value(&report)?)
            }
            PrepareTask::StartTestDb => {
                let pid = crate::test_db::start_test_database(work, version)?;
                done(format!("Test database running (PID {pid})"), json!({ "pid": pid }))
            }
            PrepareTask::ImportTestDb => {
                let names = crate::test_db::import_backup_sql(work, version, &backup_dir(run)?, password.as_deref())?;
                done(format!("Imported {} database(s)", names.len()), json!({ "imported": names }))
            }
            PrepareTask::AssembleTestSites => {
                crate::apache_smoke::stop_test_apache(work)?;
                let pending = work.join("test-sites-pending");
                for site in &i.wordpress_sites {
                    if site.is_empty() || !site.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                        return Err(MigrateError::GateBlocked("selected site needs a supported catalog folder name".into()));
                    }
                    let source = backup_dir(run)?.join("files/htdocs").join(site);
                    if !source.join("wp-config.php").is_file() { return Err(MigrateError::GateBlocked(format!("selected site {site} is missing from this run's backup"))); }
                    let destination = pending.join(site);
                    let log = work.join("reports").join(format!("test-site-{site}.log"));
                    crate::jobs::robocopy_mirror_scoped(&source, &destination, &log, Some(work))?;
                }
                done(format!("Copied {} selected test site(s)", i.wordpress_sites.len()), json!({"sites": i.wordpress_sites}))
            }
            PrepareTask::ApacheSmokeTest => {
                let result = crate::apache_smoke::apache_smoke_test(work, version)?;
                if !result.body_matches {
                    return Err(MigrateError::GateBlocked(format!(
                        "the test web server at {} didn't return the expected page",
                        result.url
                    )));
                }
                done(format!("Test web server answered at {}", result.url), serde_json::to_value(&result)?)
            }
            PrepareTask::WordPressRehearsal => {
                if i.wordpress_sites.is_empty() {
                    return Ok(TaskResult {
                        message: "No WordPress sites selected".into(),
                        output: serde_json::Value::Null,
                        skipped: true,
                    });
                }
                let mut sites = Vec::new();
                for site in &i.wordpress_sites {
                    crate::jobs::check_cancelled()?;
                    crate::jobs::report_progress(&format!("Rehearsing WordPress site {site}"));
                    let db = crate::wordpress_rollout::configure_site_db(work, version, site, true, password.as_deref())?;
                    let http = crate::wordpress_rollout::prepare_rollout_http(work, version, site, true)?;
                    let site_root = staged_xampp_root(work, version).join("htdocs").join(site);
                    let pending = work.join("test-sites-pending").join(site);
                    crate::jobs::robocopy_mirror_scoped(
                        &pending,
                        &site_root,
                        &work.join("reports").join(format!("publish-test-{site}.log")),
                        Some(work),
                    )?;
                    sites.push(json!({ "site": site, "configure_db": db, "prepare_http": http }));
                }
                done(format!("Rehearsed {} site(s)", sites.len()), json!({ "sites": sites }))
            }
            PrepareTask::PauseForManualTesting => {
                // The orchestrator handles this task itself.
                Ok(TaskResult::default())
            }
            PrepareTask::Rehearse => {
                let report = crate::rehearse::run_rehearsal(crate::rehearse::RehearseOptions {
                    work_root: work.clone(),
                    production_root: prod.clone(),
                    staged_version: version.clone(),
                    rollback_root: i.rollback_root.clone(),
                })?;
                // Informational: the blocking checks are the pre-flight gates.
                done(format!("Checklist decision: {}", report.decision), serde_json::to_value(&report)?)
            }
            PrepareTask::StartWizardSession => {
                let session = start_session(
                    work.clone(),
                    prod.clone(),
                    version.clone(),
                    i.rollback_root.clone(),
                    i.preserve_acls,
                )?;
                let profile = write_default_profile(work)?;
                done(
                    "Cutover session started",
                    json!({ "session_created_at": session.created_at, "assembly_profile": profile }),
                )
            }
            PrepareTask::WizardInitialize => wizard_step(run, WizardStepId::Initialize),
            PrepareTask::WizardPreflightGates => wizard_step(run, WizardStepId::RunGates),
            PrepareTask::WizardCutoverPlan => wizard_step(run, WizardStepId::WriteCutoverPlan),
            PrepareTask::WizardServiceBackup => wizard_step(run, WizardStepId::BackupServices),
            PrepareTask::WizardStopTestStack => wizard_step(run, WizardStepId::StopTestStack),
            PrepareTask::WizardAssemblyPreview => {
                // Start from an empty preview so it's a clean copy, and so the
                // copy's duration is a real throughput sample for the estimate.
                let preview = preview_dir(run);
                if preview.exists() {
                    std::fs::remove_dir_all(&preview)?;
                }
                wizard_step(run, WizardStepId::AssemblyPreview)
            }
            PrepareTask::EstimateDowntime => {
                crate::jobs::report_progress("Measuring what the cutover has to copy");
                let rec = run.record(PrepareTask::WizardAssemblyPreview);
                let elapsed = match (rec.started_at, rec.finished_at) {
                    (Some(s), Some(f)) => (f - s).num_milliseconds().max(1) as f64 / 1000.0,
                    _ => return Err(MigrateError::Other("no timing recorded for the preview copy".into())),
                };
                let preview_bytes = crate::disk::dir_size(&preview_dir(run));
                let datadir_bytes = crate::disk::dir_size(&prod.join("mysql").join("data"));
                let rate = (preview_bytes as f64 / elapsed).max(1.0);
                // Cutover copies the preview into production once, and the
                // datadir twice (cold snapshot, then restore).
                let bytes_to_copy = preview_bytes + 2 * datadir_bytes;
                let estimated_seconds = SERVICE_STOP_START_SECS + (bytes_to_copy as f64 / rate).ceil() as u64;
                let estimate = DowntimeEstimate {
                    bytes_to_copy,
                    measured_bytes_per_sec: rate,
                    estimated_seconds,
                    note: "Rough: based on how fast the preview copy ran, plus a fixed allowance for \
                           stopping and starting services. Copying to another drive can be slower."
                        .into(),
                };
                done(
                    format!("About {} minute(s) of downtime", estimated_seconds.div_ceil(60)),
                    serde_json::to_value(&estimate)?,
                )
            }
        }
    }

    fn start_manual_testing(&self, run: &AutopilotRun) -> Result<String> {
        if !backup_dir(run).is_ok_and(|d| crate::test_db::import_valid(&run.inputs.work_root, &d)) {
            return Err(MigrateError::GateBlocked("test database contents are missing or changed; resume preparation to rebuild them".into()));
        }
        crate::test_db::start_test_database(&run.inputs.work_root, &run.inputs.staged_version)?;
        let pid = crate::apache_smoke::start_test_apache(&run.inputs.work_root, &run.inputs.staged_version)?;
        Ok(format!("test site running at http://127.0.0.1:8080/ (PID {pid})"))
    }

    fn stop_manual_testing(&self, run: &AutopilotRun) -> Result<()> {
        crate::apache_smoke::stop_test_apache(&run.inputs.work_root)
    }

    fn still_valid(&self, task: PrepareTask, run: &AutopilotRun) -> bool {
        let staged = staged_xampp_root(&run.inputs.work_root, &run.inputs.staged_version);
        use PrepareTask::*;
        match task {
            Backup | VerifyBackup => backup_dir(run).is_ok_and(|d| {
                let report = crate::verify::verify_backup(&d);
                report.integrity_ok && (report.errors.is_empty() || run.inputs.allow_partial_backup)
            }),
            InitTestDb => crate::test_db::initialization_valid(&run.inputs.work_root),
            StartTestDb => (crate::test_db::isolated_test_db_is_running(&run.inputs.work_root)
                && !run.inputs.work_root.join("isolated-mariadb/admin-pending").exists())
                || run.record(WizardStopTestStack).status == super::run::TaskStatus::Done,
            ImportTestDb => backup_dir(run).is_ok_and(|d| crate::test_db::import_valid(&run.inputs.work_root, &d)),
            AssembleTestSites => run.inputs.wordpress_sites.iter().all(|site| run.inputs.work_root.join("test-sites-pending").join(site).join("wp-config.php").is_file()),
            Stage | CompareInstalls | ConfigPackage | IsolateTestStack | ValidateTestStack => staged.is_dir(),
            StartWizardSession | WizardInitialize | WizardPreflightGates | WizardCutoverPlan
            | WizardServiceBackup | WizardStopTestStack => load_session(&run.inputs.work_root).is_some(),
            WizardAssemblyPreview | EstimateDowntime => preview_dir(run).is_dir(),
            _ => true,
        }
    }
}
