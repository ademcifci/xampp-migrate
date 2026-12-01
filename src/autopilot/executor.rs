use serde_json::json;
use std::path::PathBuf;

use crate::cutover_wizard::{
    ensure_session, load_session, run_step_locked, start_session, write_default_profile,
    WizardContext, WizardStepId,
};
use crate::error::{MigrateError, Result};
use crate::stage::staged_xampp_root;

use super::prepare::{PrepareExecutor, PrepareTask, TaskResult};
use super::run::{assembled_wordpress_sites, AutopilotRun, DowntimeEstimate, Secrets};

/// Fixed allowance for stopping and starting both services.
const SERVICE_STOP_START_SECS: u64 = 90;

/// Bytes the promote reads to check htdocs while production is stopped: both
/// trees in full, or nothing to speak of with the quick check.
fn htdocs_check_bytes(htdocs_bytes: u64) -> u64 {
    htdocs_check_bytes_for(
        crate::file_inventory::quick_htdocs_promote_check_requested(),
        htdocs_bytes,
    )
}

fn htdocs_check_bytes_for(quick: bool, htdocs_bytes: u64) -> u64 {
    if quick {
        0
    } else {
        2 * htdocs_bytes
    }
}

/// Runs each task with the same library calls the GUI and CLI use.
pub struct RealExecutor;

fn done(message: impl Into<String>, output: serde_json::Value) -> Result<TaskResult> {
    Ok(TaskResult {
        message: message.into(),
        output,
        skipped: false,
        blocked: false,
    })
}

fn blocked(message: impl Into<String>, output: serde_json::Value) -> Result<TaskResult> {
    Ok(TaskResult {
        message: message.into(),
        output,
        skipped: false,
        blocked: true,
    })
}

fn io(e: std::io::Error) -> MigrateError {
    MigrateError::Other(e.to_string())
}

fn backup_dir(run: &AutopilotRun) -> Result<PathBuf> {
    backup_dir_from_run(run)
}

pub(super) fn backup_dir_from_run(run: &AutopilotRun) -> Result<PathBuf> {
    for task in [PrepareTask::BackupFiles, PrepareTask::BackupDatabases] {
        if let Some(path) = run
            .output_of(task)
            .get("backup_dir")
            .and_then(|v| v.as_str())
        {
            return Ok(PathBuf::from(path));
        }
    }
    Err(MigrateError::Other(
        "backup tasks have no recorded backup folder".into(),
    ))
}

pub(super) fn backup_options(
    run: &AutopilotRun,
    secrets: &Secrets,
) -> crate::backup::BackupOptions {
    let i = &run.inputs;
    let password = secrets
        .db_password
        .clone()
        .or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok());
    crate::backup::BackupOptions {
        xampp_root: Some(i.production_root.clone()),
        work_root: i.work_root.clone(),
        databases: i.databases.clone(),
        // Databases excluded as confirmed corrupt are left out too; when
        // they are the only exclusions the backup still counts as full.
        exclude_databases: {
            let mut all = i.exclude_databases.clone();
            for name in &run.confirmed_corrupt_exclusions {
                if !all.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                    all.push(name.clone());
                }
            }
            all
        },
        skip_file_copy: false,
        db_password: password,
        allow_partial_exports: i.allow_partial_backup,
        confirmed_corrupt_exclusions: run.confirmed_corrupt_exclusions.clone(),
        include_mailpit_messages: false,
    }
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
        db_password: None,
    };
    let report = run_step_locked(&mut session, step, &ctx)?;
    done(report.summary.clone(), serde_json::to_value(&report)?)
}

impl PrepareExecutor for RealExecutor {
    fn execute(
        &self,
        task: PrepareTask,
        run: &AutopilotRun,
        secrets: &Secrets,
    ) -> Result<TaskResult> {
        let i = &run.inputs;
        let work = &i.work_root;
        let prod = &i.production_root;
        let version = &i.staged_version;
        let password = secrets
            .db_password
            .clone()
            .or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok());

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
                    if !crate::safety_io::normalized(&data)?
                        .starts_with(crate::safety_io::normalized(work)?)
                    {
                        return Err(MigrateError::GateBlocked(
                            "scratch database leaves work folder".into(),
                        ));
                    }
                    std::fs::remove_dir_all(&data)?;
                }
                done(
                    if cleared {
                        "Cleared the previous test database"
                    } else {
                        "Nothing to clear"
                    },
                    json!({ "cleared": cleared }),
                )
            }
            PrepareTask::Audit => {
                let report =
                    crate::audit::run_audit_with_password(Some(prod), work, password.as_deref())
                        .map_err(io)?;
                let path = crate::audit::write_audit_report(&report, work).map_err(io)?;
                if !report.workflow.blockers.is_empty() {
                    return Err(MigrateError::GateBlocked(format!(
                        "audit found blockers: {}; see {}",
                        report.workflow.blockers.join("; "),
                        path.display()
                    )));
                }
                done(
                    format!(
                        "{}, no blockers",
                        crate::plural(report.findings.len(), "finding")
                    ),
                    json!({ "report_path": path }),
                )
            }
            PrepareTask::MigrationPlan => {
                let install =
                    crate::discover::discover_with_password(Some(prod), password.as_deref())?;
                let plan = crate::plan::MigrationPlan::from_install(&install, work);
                let path = plan.save(work).map_err(io)?;
                done("Plan written", json!({ "plan_path": path }))
            }
            PrepareTask::BackupDatabases => {
                let opts = backup_options(run, secrets);
                let dir = backup_dir_from_run(run)?;
                let manifest = crate::backup::run_backup_databases(&opts, &dir).map_err(io)?;
                let failed: Vec<String> = manifest
                    .databases
                    .iter()
                    .filter(|d| !d.success)
                    .map(|d| d.name.clone())
                    .collect();
                let output = json!({
                    "backup_dir": dir,
                    "failed_exports": failed,
                });
                let ok = failed.len();
                let message = format!(
                    "{} exported, {} failed",
                    crate::plural(manifest.databases.len() - ok, "database"),
                    ok
                );
                if !failed.is_empty() && !i.allow_partial_backup {
                    return blocked(
                        format!(
                            "{} failed ({}); see {}",
                            crate::plural(failed.len(), "database export"),
                            failed.join(", "),
                            dir.display()
                        ),
                        output,
                    );
                }
                done(message, output)
            }
            PrepareTask::BackupFiles => {
                let opts = backup_options(run, secrets);
                let dir = match backup_dir_from_run(run) {
                    Ok(d) => d,
                    Err(_) => crate::backup::new_backup_dir(work).map_err(io)?,
                };
                let manifest = crate::backup::run_backup_files(&opts, &dir).map_err(io)?;
                let fc = manifest.file_copy.as_ref();
                done(
                    format!(
                        "Copied {} under {}",
                        crate::plural(
                            fc.and_then(|c| c.files_copied).unwrap_or(0) as usize,
                            "file"
                        ),
                        dir.display()
                    ),
                    json!({ "backup_dir": dir }),
                )
            }
            PrepareTask::VerifyBackup => {
                let dir = backup_dir(run)?;
                let report = crate::verify::verify_backup(&dir);
                if !report.usable_for_full_upgrade(i.allow_partial_backup) {
                    return Err(MigrateError::GateBlocked(format!(
                        "backup verification failed: {}",
                        report.full_upgrade_refusal()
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
                    production_root: Some(i.production_root.clone()),
                })?;
                done(
                    format!("Staged XAMPP {}", report.version),
                    serde_json::to_value(&report)?,
                )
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
                let report = crate::config_pack::build_config_package(
                    crate::config_pack::ConfigPackageOptions {
                        work_root: work.clone(),
                        staged_version: version.clone(),
                        target_xampp_root: prod.to_string_lossy().replace('\\', "/"),
                    },
                )?;
                let message = if report.warnings.is_empty() {
                    "Config package written".to_string()
                } else {
                    format!(
                        "Config package written with warnings: {}",
                        report.warnings.join("; ")
                    )
                };
                done(message, serde_json::to_value(&report)?)
            }
            PrepareTask::IsolateTestStack => {
                let report = crate::isolate::run_isolate(work, version, prod)?;
                done(
                    "Test stack set up on 8080/3307",
                    serde_json::to_value(&report)?,
                )
            }
            PrepareTask::ValidateTestStack => {
                let report = crate::isolate::run_validate(work, version, prod)?;
                if !report.passed {
                    return Err(MigrateError::GateBlocked(format!(
                        "test stack validation failed: {}",
                        report.problems.join("; ")
                    )));
                }
                done(
                    "Test stack configuration valid",
                    serde_json::to_value(&report)?,
                )
            }
            PrepareTask::InitTestDb => {
                crate::test_db::stop_test_database(work, version)?;
                let report = crate::test_db::init_test_database(work, version, prod)?;
                done("Test database created", serde_json::to_value(&report)?)
            }
            PrepareTask::StartTestDb => {
                let pid = crate::test_db::start_test_database(work, version)?;
                done(
                    format!("Test database running (PID {pid})"),
                    json!({ "pid": pid }),
                )
            }
            PrepareTask::ImportTestDb => {
                let names = crate::test_db::import_backup_sql(
                    work,
                    version,
                    &backup_dir(run)?,
                    password.as_deref(),
                    i.allow_partial_backup,
                )?;
                done(
                    format!("Imported {}", crate::plural(names.len(), "database")),
                    json!({ "imported": names }),
                )
            }
            PrepareTask::AssembleTestSites => {
                crate::apache_smoke::stop_test_apache(work)?;
                if i.wordpress_sites.is_empty() {
                    return Ok(TaskResult {
                        message: "No WordPress sites selected".into(),
                        output: json!({ "assembled": [], "skipped": [] }),
                        skipped: true,
                        blocked: false,
                    });
                }
                let pending = work.join("test-sites-pending");
                let htdocs_backup = backup_dir(run)?.join("files/htdocs");
                let mut assembled = Vec::new();
                let mut skipped = Vec::new();
                for site in &i.wordpress_sites {
                    crate::jobs::check_cancelled()?;
                    let destination = pending.join(site);
                    // Always mirror from this run's backup, even when a
                    // pending copy is already there. Whenever this task runs,
                    // any existing copy predates it: a WordPress rehearsal
                    // may have rewritten its wp-config.php for a test
                    // database (and accounts) that a fresh run has since
                    // reset, which would fail every rehearsal (AP-A02).
                    // Within one run the rehearsal step still picks up its
                    // own rewritten config when only that step is resumed.
                    if let Err(e) = crate::wordpress_rollout::validate_site_folder_name(site) {
                        skipped.push(json!({ "site": site, "reason": e.to_string() }));
                        continue;
                    }
                    let source = match crate::discover::wp_site_root_relative(&htdocs_backup, site)
                    {
                        Some(rel) => htdocs_backup.join(rel),
                        None => {
                            let expected = htdocs_backup.join(site).join("wp-config.php");
                            let hint = if !htdocs_backup.is_dir() {
                                "the backup has no files/htdocs tree (file copy may be incomplete)"
                            } else if htdocs_backup.join(site).is_dir() {
                                "the folder is present but no wp-config.php was found under it in the backup"
                            } else {
                                "that top-level folder is not in the backup"
                            };
                            skipped.push(json!({
                                "site": site,
                                "reason": format!(
                                    "missing from backup (looked under {}; {})",
                                    expected.display(),
                                    hint
                                ),
                            }));
                            continue;
                        }
                    };
                    if !source.join("wp-config.php").is_file() {
                        skipped.push(json!({
                            "site": site,
                            "reason": format!(
                                "missing wp-config.php in backup at {}",
                                source.join("wp-config.php").display()
                            ),
                        }));
                        continue;
                    }
                    let log = work.join("reports").join(format!("test-site-{site}.log"));
                    match crate::jobs::robocopy_mirror_scoped(
                        &source,
                        &destination,
                        &log,
                        Some(work),
                    ) {
                        Ok(_) => {
                            // Verify the copy that will be used, against the
                            // backup's recorded hashes (PR-01): a mismatch is
                            // skipped, never reported as assembled.
                            match verify_site_copy(
                                &backup_dir(run)?,
                                &htdocs_backup,
                                &source,
                                &destination,
                            ) {
                                Ok(()) => assembled.push(site.clone()),
                                Err(reason) => {
                                    let _ = std::fs::remove_dir_all(&destination);
                                    skipped.push(json!({ "site": site, "reason": reason }));
                                }
                            }
                        }
                        Err(e) => skipped.push(json!({ "site": site, "reason": e.to_string() })),
                    }
                }
                let output = json!({ "assembled": assembled, "skipped": skipped });
                if assembled.is_empty() {
                    return blocked(
                        format!(
                            "could not copy any of the {} from the backup",
                            crate::plural(i.wordpress_sites.len(), "selected WordPress site")
                        ),
                        output,
                    );
                }
                let message = if skipped.is_empty() {
                    format!(
                        "Copied {}",
                        crate::plural(assembled.len(), "selected test site")
                    )
                } else {
                    let names: Vec<String> = skipped
                        .iter()
                        .filter_map(|s| s.get("site").and_then(|v| v.as_str()).map(str::to_string))
                        .collect();
                    format!(
                        "Copied {} of {}; skipped: {}",
                        assembled.len(),
                        crate::plural(i.wordpress_sites.len(), "selected test site"),
                        names.join(", ")
                    )
                };
                done(message, output)
            }
            PrepareTask::ApacheSmokeTest => {
                let result = crate::apache_smoke::apache_smoke_test(work, version)?;
                if result.body_matches {
                    return done(
                        format!("Test web server answered at {}", result.url),
                        serde_json::to_value(&result)?,
                    );
                }
                let detail = result.detail.clone().unwrap_or_else(|| {
                    format!(
                        "the test web server at {} didn't return the expected page",
                        result.url
                    )
                });
                if !assembled_wordpress_sites(run).is_empty() {
                    return done(
                        format!(
                            "Smoke file check failed ({detail}); continuing — WordPress rehearsal will exercise the real site URLs"
                        ),
                        serde_json::to_value(&result)?,
                    );
                }
                Err(MigrateError::GateBlocked(detail))
            }
            PrepareTask::WordPressRehearsal => {
                let targets = assembled_wordpress_sites(run);
                if targets.is_empty() {
                    return Ok(TaskResult {
                        message: "No WordPress sites to rehearse".into(),
                        output: json!({ "rehearsed": [], "skipped": [] }),
                        skipped: true,
                        blocked: false,
                    });
                }
                let total = targets.len();
                let mut rehearsed = Vec::new();
                let mut skipped = Vec::new();
                let mut sites = Vec::new();
                for site in targets {
                    crate::jobs::check_cancelled()?;
                    crate::jobs::report_progress(&format!("Rehearsing WordPress site {site}"));
                    let site_root = staged_xampp_root(work, version).join("htdocs").join(&site);
                    // A published config is not proof its credentials still
                    // work: resume may have rebuilt/reimported the isolated
                    // database. Revalidate the pending copy against that
                    // database, then publish the checked credentials again.
                    let pending = work.join("test-sites-pending").join(&site);
                    let outcome: std::result::Result<
                        (serde_json::Value, serde_json::Value),
                        MigrateError,
                    > = (|| {
                        let db = crate::wordpress_rollout::configure_site_db(
                            work,
                            version,
                            &site,
                            true,
                            password.as_deref(),
                        )?;
                        let http = crate::wordpress_rollout::prepare_rollout_http(
                            work, version, &site, true,
                        )?;
                        crate::jobs::robocopy_mirror_scoped(
                            &pending,
                            &site_root,
                            &work
                                .join("reports")
                                .join(format!("publish-test-{site}.log")),
                            Some(work),
                        )?;
                        Ok((serde_json::to_value(db)?, serde_json::to_value(http)?))
                    })();
                    match outcome {
                        Ok((db, http)) => {
                            rehearsed.push(site.clone());
                            sites.push(
                                json!({ "site": site, "configure_db": db, "prepare_http": http }),
                            );
                        }
                        Err(e) => skipped.push(json!({ "site": site, "reason": e.to_string() })),
                    }
                }
                let output = json!({ "rehearsed": rehearsed, "skipped": skipped, "sites": sites });
                if rehearsed.is_empty() {
                    return blocked(
                        "could not rehearse any WordPress site on the test stack",
                        output,
                    );
                }
                let message = if skipped.is_empty() {
                    format!("Rehearsed {}", crate::plural(rehearsed.len(), "site"))
                } else {
                    let names: Vec<String> = skipped
                        .iter()
                        .filter_map(|s| s.get("site").and_then(|v| v.as_str()).map(str::to_string))
                        .collect();
                    format!(
                        "Rehearsed {} of {}; skipped: {}",
                        rehearsed.len(),
                        crate::plural(total, "site"),
                        names.join(", ")
                    )
                };
                done(message, output)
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
                done(
                    format!("Checklist decision: {}", report.decision),
                    serde_json::to_value(&report)?,
                )
            }
            PrepareTask::StartWizardSession => {
                let mut session = start_session(
                    work.clone(),
                    prod.clone(),
                    version.clone(),
                    i.rollback_root.clone(),
                    i.preserve_acls,
                )?;
                // Shown by the wizard and the gates: what the backup leaves out.
                if !run.confirmed_corrupt_exclusions.is_empty() {
                    session.confirmed_corrupt_exclusions = run.confirmed_corrupt_exclusions.clone();
                    crate::cutover_wizard::save_session(&mut session)?;
                }
                let mut carry = crate::carry_forward::load_decisions(work)?;
                if carry.carry_mailpit_messages != i.carry_mailpit_messages {
                    carry.carry_mailpit_messages = i.carry_mailpit_messages;
                    crate::carry_forward::save_decisions(work, &carry)?;
                }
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
                if crate::carry_forward::load_decisions(work)?.carry_mailpit_messages {
                    crate::mailpit_update::carry::require_stopped(
                        &crate::module_process::LiveProcesses,
                        &run.inputs.production_root,
                    )?;
                }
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
                    _ => {
                        return Err(MigrateError::Other(
                            "no timing recorded for the preview copy".into(),
                        ))
                    }
                };
                let preview_bytes = crate::disk::dir_size(&preview_dir(run));
                let datadir_bytes = crate::disk::dir_size(&prod.join("mysql").join("data"));
                let rate = (preview_bytes as f64 / elapsed).max(1.0);
                // Cutover copies the preview into production once, and the
                // datadir twice (cold snapshot, then restore).
                let bytes_to_copy = preview_bytes + 2 * datadir_bytes;
                // While stopped, the promote also reads every htdocs file
                // twice (production and the copy) to check it, unless the
                // quick check (sizes and dates) is on. Retain the legacy
                // numeric estimate for saved-run compatibility only: copy
                // throughput does not predict serial per-file checks.
                let htdocs = prod.join("htdocs");
                let htdocs_bytes = crate::disk::dir_size(&htdocs);
                let htdocs_files = walkdir::WalkDir::new(&htdocs)
                    .into_iter()
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_type().is_file())
                    .count() as u64;
                let htdocs_check_bytes = htdocs_check_bytes(htdocs_bytes);
                let estimated_seconds = SERVICE_STOP_START_SECS
                    + ((bytes_to_copy + htdocs_check_bytes) as f64 / rate).ceil() as u64;
                let estimate = DowntimeEstimate {
                    bytes_to_copy,
                    htdocs_check_bytes,
                    htdocs_files,
                    measured_bytes_per_sec: rate,
                    estimated_seconds,
                    note: "The downtime can't be predicted. Full checking reads both htdocs trees while sites are stopped; Quick check compares sizes and dates. Many small files can take far longer than their size suggests."
                        .into(),
                };
                done(
                    format!(
                        "Not estimated. htdocs holds approximately {} ({:.1} GiB); {}",
                        crate::plural(htdocs_files as usize, "file"),
                        htdocs_bytes as f64 / (1u64 << 30) as f64,
                        if crate::file_inventory::quick_htdocs_promote_check_requested() {
                            "Quick check compares sizes and dates while sites are stopped"
                        } else {
                            "full checking reads both trees while sites are stopped"
                        }
                    ),
                    serde_json::to_value(&estimate)?,
                )
            }
        }
    }

    fn start_manual_testing(&self, run: &AutopilotRun) -> Result<String> {
        if !backup_dir(run).is_ok_and(|d| crate::test_db::import_valid(&run.inputs.work_root, &d)) {
            return Err(MigrateError::GateBlocked(
                "test database contents are missing or changed; resume preparation to rebuild them"
                    .into(),
            ));
        }
        crate::test_db::start_test_database(&run.inputs.work_root, &run.inputs.staged_version)?;
        let pid = crate::apache_smoke::start_test_apache(
            &run.inputs.work_root,
            &run.inputs.staged_version,
        )?;
        Ok(format!(
            "test site running at http://127.0.0.1:8080/ (PID {pid})"
        ))
    }

    fn stop_manual_testing(&self, run: &AutopilotRun) -> Result<()> {
        crate::apache_smoke::stop_test_apache(&run.inputs.work_root)
    }
    fn still_valid(&self, task: PrepareTask, run: &AutopilotRun) -> bool {
        let staged = staged_xampp_root(&run.inputs.work_root, &run.inputs.staged_version);
        use PrepareTask::*;
        match task {
            BackupDatabases => backup_dir_from_run(run).is_ok_and(|d| {
                if !d.join("sql").is_dir() {
                    return false;
                }
                crate::manifest::BackupManifest::load(&d).is_ok_and(|m| {
                    let failed = m.databases.iter().filter(|r| !r.success).count();
                    failed == 0 || run.inputs.allow_partial_backup
                })
            }),
            BackupFiles => backup_dir_from_run(run).is_ok_and(|d| {
                let manifest = crate::manifest::BackupManifest::load(&d).ok();
                manifest
                    .as_ref()
                    .and_then(|m| m.file_copy.as_ref())
                    .is_some_and(|fc| {
                        // An unreadable count can't rule out failed files: redo.
                        fc.files_failed == Some(0)
                            && d.join("file-inventory.json").is_file()
                            && d.join(&fc.log_path).is_file()
                    })
            }),
            VerifyBackup => backup_dir(run).is_ok_and(|d| {
                crate::verify::backup_still_verified(&d, run.inputs.allow_partial_backup)
            }),
            InitTestDb => crate::test_db::initialization_valid(&run.inputs.work_root),
            StartTestDb => {
                (crate::test_db::isolated_test_db_is_running(&run.inputs.work_root)
                    && !run
                        .inputs
                        .work_root
                        .join("isolated-mariadb/admin-pending")
                        .exists())
                    || run.record(WizardStopTestStack).status == super::run::TaskStatus::Done
            }
            ImportTestDb => backup_dir(run)
                .is_ok_and(|d| crate::test_db::import_valid(&run.inputs.work_root, &d)),
            AssembleTestSites => {
                let selected = &run.inputs.wordpress_sites;
                if selected.is_empty() {
                    return true;
                }
                let assembled = assembled_wordpress_sites(run);
                !assembled.is_empty()
                    && assembled.iter().all(|site| {
                        run.inputs
                            .work_root
                            .join("test-sites-pending")
                            .join(site)
                            .join("wp-config.php")
                            .is_file()
                    })
            }
            Stage => crate::stage::stage_is_complete(&staged),
            CompareInstalls | ConfigPackage | IsolateTestStack | ValidateTestStack => {
                staged.is_dir()
            }
            StartWizardSession | WizardInitialize | WizardPreflightGates | WizardCutoverPlan
            | WizardServiceBackup | WizardStopTestStack => {
                load_session(&run.inputs.work_root).is_some()
            }
            WizardAssemblyPreview | EstimateDowntime => preview_dir(run).is_dir(),
            _ => true,
        }
    }
}

/// Checks a site copied from the backup's `files/htdocs` against the
/// backup's file inventory. Without a full inventory there is nothing to
/// compare with, and the copy stands (the backup itself was verified).
fn verify_site_copy(
    backup: &std::path::Path,
    htdocs_backup: &std::path::Path,
    source: &std::path::Path,
    destination: &std::path::Path,
) -> std::result::Result<(), String> {
    let Ok(raw) = std::fs::read(backup.join("file-inventory.json")) else {
        return Ok(());
    };
    let Ok(inventory) = serde_json::from_slice::<crate::file_inventory::FileInventory>(&raw) else {
        return Ok(());
    };
    let Ok(prefix) = source.strip_prefix(backup.join("files")) else {
        let _ = htdocs_backup;
        return Ok(());
    };
    inventory
        .verify_copy_of(prefix, destination)
        .map(|_| ())
        .map_err(|e| {
            format!("the copy doesn't match the backup it was made from, so it was removed ({e})")
        })
}

#[cfg(test)]
mod htdocs_estimate_tests {
    #[test]
    fn the_full_htdocs_check_reads_both_trees_and_the_quick_one_none() {
        assert_eq!(super::htdocs_check_bytes_for(false, 5_000), 10_000);
        assert_eq!(super::htdocs_check_bytes_for(true, 5_000), 0);
    }
}
