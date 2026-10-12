use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Command;

use crate::cutover::{build_plan, run_backup_services, run_gates, CutoverOptions};
use crate::cutover_wizard::assembly::{apply_htdocs_overlay, load_profile};
use crate::cutover_wizard::safety::{
    production_reads_allowed, production_writes_allowed, require_production_reads,
    require_production_writes,
};
use crate::cutover_wizard::session::{
    CutoverWizardSession, StepOutcome, WizardStepId, record_step, save_session,
};
use crate::error::{MigrateError, Result};
use crate::jobs::robocopy_mirror;
use crate::ports::is_port_free;
use crate::stage::staged_xampp_root;
use crate::test_db::stop_test_database;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRunReport {
    pub step: WizardStepId,
    pub summary: String,
    pub dry_run: bool,
    pub skipped: bool,
    pub report_path: Option<PathBuf>,
    pub planned_commands: Vec<String>,
}

pub struct WizardContext {
    pub allow_production_writes: bool,
    pub allow_production_reads: bool,
}

fn cutover_opts(session: &CutoverWizardSession) -> CutoverOptions {
    CutoverOptions {
        work_root: session.work_root.clone(),
        production_root: session.production_root.clone(),
        staged_version: session.staged_version.clone(),
        rollback_root: session.rollback_root.clone(),
    }
}

pub fn run_step(
    session: &mut CutoverWizardSession,
    step: WizardStepId,
    ctx: &WizardContext,
) -> Result<StepRunReport> {
    let dry_run_writes = !production_writes_allowed(ctx.allow_production_writes);
    let dry_run_reads = !production_reads_allowed(ctx.allow_production_reads);
    let report = match step {
        WizardStepId::Initialize => run_initialize(session, ctx)?,
        WizardStepId::RunGates => run_gates_step(session)?,
        WizardStepId::WriteCutoverPlan => run_plan_step(session)?,
        WizardStepId::BackupServices => run_backup_services_step(session)?,
        WizardStepId::ColdDbSnapshot => {
            run_cold_db_snapshot(session, dry_run_reads, ctx.allow_production_reads)?
        }
        WizardStepId::StopTestStack => run_stop_test_stack(session)?,
        WizardStepId::AssemblyPreview => run_assembly_preview(session)?,
        WizardStepId::StopProductionServices => {
            run_stop_production(session, dry_run_writes, &["Apache2.4", "mysql"])?
        }
        WizardStepId::PromoteTree => run_promote_tree(session, dry_run_writes)?,
        WizardStepId::ValidateProduction => {
            run_validate_production(session, dry_run_reads, ctx.allow_production_reads)?
        }
        WizardStepId::StartProductionServices => {
            run_start_production(session, dry_run_writes, &["mysql", "Apache2.4"])?
        }
        WizardStepId::RollbackProduction => run_rollback_production(session, dry_run_writes)?,
        WizardStepId::Complete => run_complete(session)?,
    };
    let outcome = if report.skipped {
        StepOutcome::Skipped
    } else if report.dry_run && (step.touches_production() || step.reads_production_files()) {
        StepOutcome::DryRun
    } else {
        StepOutcome::Completed
    };
    record_step(
        session,
        step,
        outcome,
        report.summary.clone(),
        report.report_path.clone(),
    )?;
    Ok(report)
}

fn run_initialize(session: &mut CutoverWizardSession, ctx: &WizardContext) -> Result<StepRunReport> {
    session.production_writes_enabled = production_writes_allowed(ctx.allow_production_writes);
    session.updated_at = Utc::now();
    save_session(session)?;
    let mode = if session.production_writes_enabled {
        "production writes ENABLED (env + setting)"
    } else {
        "safe mode: production XAMPP will not be modified"
    };
    Ok(StepRunReport {
        step: WizardStepId::Initialize,
        skipped: false,
        summary: format!("Session ready. {mode}."),
        dry_run: !session.production_writes_enabled,
        report_path: Some(crate::cutover_wizard::session::session_path(&session.work_root)),
        planned_commands: vec![],
    })
}

fn run_gates_step(session: &CutoverWizardSession) -> Result<StepRunReport> {
    let gates = run_gates(&cutover_opts(session))?;
    Ok(StepRunReport {
        step: WizardStepId::RunGates,
        skipped: false,
        summary: format!("Gates decision: {}", gates.decision),
        dry_run: false,
        report_path: Some(gates.report_path),
        planned_commands: vec![],
    })
}

fn run_plan_step(session: &CutoverWizardSession) -> Result<StepRunReport> {
    let plan = build_plan(&cutover_opts(session))?;
    Ok(StepRunReport {
        step: WizardStepId::WriteCutoverPlan,
        skipped: false,
        summary: "Cutover plan written".into(),
        dry_run: false,
        report_path: Some(plan.report_path),
        planned_commands: vec![],
    })
}

fn run_backup_services_step(session: &CutoverWizardSession) -> Result<StepRunReport> {
    let report = run_backup_services(&session.work_root, vec![])?;
    Ok(StepRunReport {
        step: WizardStepId::BackupServices,
        skipped: false,
        summary: format!("Backed up {} service(s) under work root", report.services.len()),
        dry_run: false,
        report_path: Some(report.backup_dir),
        planned_commands: vec![],
    })
}

fn run_stop_test_stack(session: &CutoverWizardSession) -> Result<StepRunReport> {
    stop_test_database(&session.work_root)?;
    Ok(StepRunReport {
        step: WizardStepId::StopTestStack,
        skipped: false,
        summary: "Stop signal sent to isolated test MariaDB (if it was running)".into(),
        dry_run: false,
        report_path: None,
        planned_commands: vec![],
    })
}

fn run_assembly_preview(session: &CutoverWizardSession) -> Result<StepRunReport> {
    let staged = staged_xampp_root(&session.work_root, &session.staged_version);
    if !staged.is_dir() {
        return Err(MigrateError::Other("staged XAMPP not found; run stage first".into()));
    }
    let preview = session
        .work_root
        .join("cutover-wizard")
        .join("promotion-preview")
        .join(&session.staged_version);
    std::fs::create_dir_all(&preview)?;
    let log = session
        .work_root
        .join("cutover-wizard")
        .join("promotion-preview-robocopy.log");
    robocopy_mirror(&staged, &preview, &log)?;
    let profile = load_profile(&session.work_root);
    let overlay_log = apply_htdocs_overlay(&session.work_root, &preview)?;
    let manifest_path = session.work_root.join("cutover-wizard").join("promotion-preview-manifest.json");
    let manifest = serde_json::json!({
        "created_at": Utc::now(),
        "source_staged": staged,
        "preview_dir": preview,
        "assembly_profile": profile,
        "htdocs_overlay_log": overlay_log,
        "note": "Preview only — production tree is untouched",
    });
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;
    Ok(StepRunReport {
        step: WizardStepId::AssemblyPreview,
        skipped: false,
        summary: format!(
            "Copied staged tree to preview at {} (not production)",
            preview.display()
        ),
        dry_run: false,
        report_path: Some(manifest_path),
        planned_commands: vec![],
    })
}

fn run_stop_production(
    session: &CutoverWizardSession,
    dry_run: bool,
    services: &[&str],
) -> Result<StepRunReport> {
    let mut planned = Vec::new();
    for name in services {
        planned.push(format!("sc.exe stop {}", name));
    }
    if dry_run {
        return Ok(StepRunReport {
            step: WizardStepId::StopProductionServices,
            skipped: false,
            summary: "Dry run: would stop production services (no changes made)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_production_writes(session.production_writes_enabled, "Stopping production services")?;
    for name in services {
        let status = Command::new("sc.exe").args(["stop", name]).status();
        if status.is_err() {
            return Err(MigrateError::Other(format!("failed to stop service {}", name)));
        }
    }
    Ok(StepRunReport {
        step: WizardStepId::StopProductionServices,
        skipped: false,
        summary: "Production services stop requested via sc.exe".into(),
        dry_run: false,
        report_path: None,
        planned_commands: planned,
    })
}

fn run_promote_tree(session: &mut CutoverWizardSession, dry_run: bool) -> Result<StepRunReport> {
    let prod = &session.production_root;
    let rollback = &session.rollback_root;
    let preview = session
        .work_root
        .join("cutover-wizard")
        .join("promotion-preview")
        .join(&session.staged_version);
    let planned = vec![
        format!("verify rollback path free: {}", rollback.display()),
        format!("move {} -> {}", prod.display(), rollback.display()),
        format!("mirror {} -> {}", preview.display(), prod.display()),
    ];
    if dry_run {
        return Ok(StepRunReport {
            step: WizardStepId::PromoteTree,
            skipped: false,
            summary: "Dry run: would rename production to rollback and promote preview (no changes made)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_production_writes(session.production_writes_enabled, "Promoting tree to production")?;
    if rollback.exists() {
        return Err(MigrateError::GateBlocked(format!(
            "rollback path already exists: {}",
            rollback.display()
        )));
    }
    if !preview.is_dir() {
        return Err(MigrateError::GateBlocked(
            "run Assembly preview before promote".into(),
        ));
    }
    std::fs::rename(prod, rollback)?;
    let log = session
        .work_root
        .join("cutover-wizard")
        .join("promote-to-production-robocopy.log");
    robocopy_mirror(&preview, prod, &log)?;
    session.promote_live_completed = true;
    save_session(session)?;
    Ok(StepRunReport {
        step: WizardStepId::PromoteTree,
        skipped: false,
        summary: "Production tree swapped using promotion preview".into(),
        dry_run: false,
        report_path: None,
        planned_commands: planned,
    })
}

fn run_cold_db_snapshot(
    session: &CutoverWizardSession,
    dry_run_reads: bool,
    allow_reads: bool,
) -> Result<StepRunReport> {
    let source = session.production_root.join("mysql").join("data");
    let dest = session.work_root.join("mysql-data-recovery");
    let planned = vec![
        format!(
            "robocopy {} {} (requires MariaDB stopped)",
            source.display(),
            dest.display()
        ),
    ];
    if dry_run_reads {
        return Ok(StepRunReport {
            step: WizardStepId::ColdDbSnapshot,
            skipped: false,
            summary: "Dry run: would copy mysql/data to work-root/mysql-data-recovery (no reads until enabled)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_production_reads(allow_reads, "Cold DB snapshot")?;
    if !source.is_dir() {
        return Err(MigrateError::Other(format!(
            "production datadir not found: {}",
            source.display()
        )));
    }
    if !is_port_free(3306) {
        return Err(MigrateError::GateBlocked(
            "port 3306 is in use — stop production MariaDB before cold snapshot".into(),
        ));
    }
    std::fs::create_dir_all(&dest)?;
    let log = session
        .work_root
        .join("cutover-wizard")
        .join("cold-db-robocopy.log");
    robocopy_mirror(&source, &dest, &log)?;
    Ok(StepRunReport {
        step: WizardStepId::ColdDbSnapshot,
        skipped: false,
        summary: format!(
            "Copied datadir to {} (production files read only; gate marker ibdata1 expected)",
            dest.display()
        ),
        dry_run: false,
        report_path: Some(log),
        planned_commands: planned,
    })
}

fn run_validate_production(
    session: &CutoverWizardSession,
    dry_run_reads: bool,
    allow_reads: bool,
) -> Result<StepRunReport> {
    let httpd = session.production_root.join("apache\\bin\\httpd.exe");
    let conf = session
        .production_root
        .join("apache\\conf\\httpd.conf");
    let cmd = format!("{} -t -f {}", httpd.display(), conf.display());
    if dry_run_reads {
        return Ok(StepRunReport {
            step: WizardStepId::ValidateProduction,
            skipped: false,
            summary: "Dry run: would run httpd -t on production (enable readonly access to execute)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: vec![cmd],
        });
    }
    require_production_reads(allow_reads, "Production httpd -t validation")?;
    if !httpd.is_file() {
        return Err(MigrateError::Other("httpd.exe not found under production root".into()));
    }
    let output = Command::new(&httpd)
        .args(["-t", "-f", &conf.to_string_lossy()])
        .output()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    let ok = output.status.success();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !ok {
        return Err(MigrateError::GateBlocked(format!(
            "httpd -t failed: {}{}",
            stdout,
            stderr
        )));
    }
    Ok(StepRunReport {
        step: WizardStepId::ValidateProduction,
        skipped: false,
        summary: "httpd -t passed on production paths (read-only check)".into(),
        dry_run: false,
        report_path: None,
        planned_commands: vec![cmd],
    })
}

fn run_rollback_production(
    session: &mut CutoverWizardSession,
    dry_run: bool,
) -> Result<StepRunReport> {
    let prod = &session.production_root;
    let rollback = &session.rollback_root;
    let planned = vec![
        "sc.exe stop Apache2.4".into(),
        "sc.exe stop mysql".into(),
        format!("move {} -> work-root/displaced-promoted", prod.display()),
        format!("move {} -> {}", rollback.display(), prod.display()),
        "sc.exe start mysql".into(),
        "sc.exe start Apache2.4".into(),
    ];
    if !session.promote_live_completed {
        return Ok(StepRunReport {
            step: WizardStepId::RollbackProduction,
            skipped: true,
            summary: "Skipped: no live promote recorded in this session".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    if dry_run {
        return Ok(StepRunReport {
            step: WizardStepId::RollbackProduction,
            skipped: false,
            summary: "Dry run: would restore rollback tree to production path".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_production_writes(session.production_writes_enabled, "Production rollback")?;
    if !rollback.is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "rollback path missing: {}",
            rollback.display()
        )));
    }
    for name in ["Apache2.4", "mysql"] {
        let _ = Command::new("sc.exe").args(["stop", name]).status();
    }
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let displaced = session
        .work_root
        .join("cutover-wizard")
        .join(format!("displaced-promoted-{stamp}"));
    if prod.exists() {
        std::fs::rename(prod, &displaced)?;
    }
    std::fs::rename(rollback, prod)?;
    session.promote_live_completed = false;
    save_session(session)?;
    for name in ["mysql", "Apache2.4"] {
        let _ = Command::new("sc.exe").args(["start", name]).status();
    }
    Ok(StepRunReport {
        step: WizardStepId::RollbackProduction,
        skipped: false,
        summary: format!(
            "Restored production from rollback; displaced tree at {}",
            displaced.display()
        ),
        dry_run: false,
        report_path: Some(displaced),
        planned_commands: planned,
    })
}

fn run_start_production(
    session: &CutoverWizardSession,
    dry_run: bool,
    services: &[&str],
) -> Result<StepRunReport> {
    let planned: Vec<String> = services
        .iter()
        .map(|name| format!("sc.exe start {}", name))
        .collect();
    if dry_run {
        return Ok(StepRunReport {
            step: WizardStepId::StartProductionServices,
            skipped: false,
            summary: "Dry run: would start production services (no changes made)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_production_writes(session.production_writes_enabled, "Starting production services")?;
    for name in services {
        let _ = Command::new("sc.exe").args(["start", name]).status();
    }
    Ok(StepRunReport {
        step: WizardStepId::StartProductionServices,
        skipped: false,
        summary: "Production services start requested via sc.exe".into(),
        dry_run: false,
        report_path: None,
        planned_commands: planned,
    })
}

fn run_complete(session: &CutoverWizardSession) -> Result<StepRunReport> {
    Ok(StepRunReport {
        step: WizardStepId::Complete,
        skipped: false,
        summary: "Wizard marked complete (review history and reports)".into(),
        dry_run: false,
        report_path: Some(crate::cutover_wizard::session::session_path(&session.work_root)),
        planned_commands: vec![],
    })
}

pub fn list_step_descriptions(allow_writes: bool, allow_reads: bool) -> Vec<StepDescription> {
    WizardStepId::all_in_order()
        .iter()
        .map(|id| StepDescription {
            id: *id,
            title: id.title().to_string(),
            touches_production: id.touches_production(),
            reads_production: id.reads_production_files(),
            default_mode: default_mode_for_step(*id, allow_writes, allow_reads),
        })
        .collect()
}

fn default_mode_for_step(id: WizardStepId, allow_writes: bool, allow_reads: bool) -> String {
    if id.reads_production_files() && !production_reads_allowed(allow_reads) {
        return "dry_run".to_string();
    }
    if id.touches_production() && !production_writes_allowed(allow_writes) {
        return "dry_run".to_string();
    }
    if id.touches_production() || id.reads_production_files() {
        "live".to_string()
    } else {
        "safe".to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepDescription {
    pub id: WizardStepId,
    pub title: String,
    pub touches_production: bool,
    pub reads_production: bool,
    pub default_mode: String,
}
