use chrono::Utc;
use std::path::{Path, PathBuf};

use crate::discover::{discover_with_password, scan_wordpress_sites};
use crate::manifest::{AuditReport, Finding, FindingSeverity, WorkspaceLayout};
use crate::phase::WorkflowStatus;

pub fn run_audit(xampp_root: Option<&Path>, work_root: &Path) -> std::io::Result<AuditReport> {
    let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
    run_audit_with_password(xampp_root, work_root, password.as_deref())
}

/// `run_audit` with an explicit root password (see `discover_with_password`).
pub fn run_audit_with_password(
    xampp_root: Option<&Path>,
    work_root: &Path,
    db_password: Option<&str>,
) -> std::io::Result<AuditReport> {
    let layout = WorkspaceLayout::new(work_root.to_path_buf());

    let install = discover_with_password(xampp_root, db_password)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::NotFound, e.to_string()))?;
    crate::safety_io::separate(&install.root, work_root)?;
    let mut findings = Vec::new();
    let mut workflow = WorkflowStatus::new();
    if let Ok(staged) = std::fs::read_dir(&layout.staged) {
        for entry in staged.flatten().filter(|e| e.path().is_dir()) {
            if let Some(message) = crate::phpmyadmin_update::inventory::downgrade_warning(
                &install.root,
                &entry.path().join("xampp"),
            ) {
                findings.push(Finding {
                    severity: FindingSeverity::Warn,
                    area: "phpmyadmin".into(),
                    message,
                });
            }
            if let Some(message) =
                crate::mariadb_update::downgrade_blocker(&install.root, &entry.path().join("xampp"))
            {
                findings.push(Finding {
                    severity: FindingSeverity::Blocker,
                    area: "mysql".into(),
                    message,
                });
                workflow
                    .blockers
                    .push("Staged MariaDB is older than the installed one".into());
            }
        }
    }

    findings.push(Finding {
        severity: FindingSeverity::Info,
        area: "install".into(),
        message: format!("XAMPP root: {}", install.root.display()),
    });

    if install.apache.is_some() {
        findings.push(Finding {
            severity: FindingSeverity::Info,
            area: "apache".into(),
            message: install
                .apache
                .as_ref()
                .map(|a| a.version_hint.clone())
                .unwrap_or_default(),
        });
    } else {
        findings.push(Finding {
            severity: FindingSeverity::Blocker,
            area: "apache".into(),
            message: "httpd.exe not found".into(),
        });
        workflow.blockers.push("Apache binary missing".into());
    }

    if install.mysql.is_some() {
        findings.push(Finding {
            severity: FindingSeverity::Info,
            area: "mysql".into(),
            message: install
                .mysql
                .as_ref()
                .map(|m| m.version_hint.clone())
                .unwrap_or_default(),
        });
    } else {
        findings.push(Finding {
            severity: FindingSeverity::Blocker,
            area: "mysql".into(),
            message: "mysqld.exe not found".into(),
        });
        workflow
            .blockers
            .push("MariaDB/MySQL binary missing".into());
    }

    // A warning only: someone moving to a new server may not care, and the
    // full upgrade can't fix it anyway (its newest XAMPP brings PHP 8.2.12).
    if let Some(note) = install
        .php
        .as_ref()
        .and_then(|p| crate::php_update::PhpVersion::from_php_v(&p.version_hint))
        .and_then(|v| {
            crate::php_update::support::security_note(
                &v,
                work_root,
                chrono::Local::now().date_naive(),
            )
        })
    {
        findings.push(Finding {
            severity: FindingSeverity::Warn,
            area: "php".into(),
            message: format!(
                "{note} Use Update PHP only to install a fixed PHP without a full upgrade."
            ),
        });
    }

    // A warning for the same reason as PHP's: the full upgrade's newest XAMPP
    // brings the same end-of-life MariaDB 10.4.
    if let Some(note) = install
        .mysql
        .as_ref()
        .and_then(
            |m| match crate::mariadb_update::parse_banner(&m.version_hint)? {
                crate::mariadb_update::ServerBanner::MariaDb { version } => Some(version),
                crate::mariadb_update::ServerBanner::MySql { .. } => None,
            },
        )
        .and_then(|v| {
            crate::mariadb_update::support::support_note(
                &v,
                work_root,
                chrono::Local::now().date_naive(),
            )
        })
    {
        findings.push(Finding {
            severity: FindingSeverity::Warn,
            area: "mysql".into(),
            message: format!("{note} Use Update MariaDB only to install a supported MariaDB without a full upgrade."),
        });
    }

    for svc in &install.services {
        findings.push(Finding {
            severity: FindingSeverity::Info,
            area: "service".into(),
            message: format!("{} — {} — {}", svc.name, svc.state, svc.image_path),
        });
    }

    if let Some(message) = crate::services::production_services_blocker(&install.root) {
        findings.push(Finding {
            severity: FindingSeverity::Blocker,
            area: "service".into(),
            message,
        });
        workflow
            .blockers
            .push("Windows services for this XAMPP install".into());
    }

    if let Some(err) = &install.database_discovery_error {
        // Distinct from "genuinely zero databases" below: here discovery was
        // *attempted and failed* (unreachable server, bad credentials), so
        // we actually don't know what's in there. Treating this the same as
        // a legitimately empty install let plan/backup look "fine" while
        // silently backing up nothing — see audit.
        findings.push(Finding {
            severity: FindingSeverity::Blocker,
            area: "database".into(),
            message: format!(
                "Database discovery failed, so the database list below is unknown, not empty: {err}. \
                 Fix connectivity/XAMPP_TOOLBOX_DB_PASSWORD before trusting backup/plan."
            ),
        });
        workflow.blockers.push("Database discovery failed".into());
    } else if install.detected_databases.is_empty() {
        findings.push(Finding {
            severity: FindingSeverity::Warn,
            area: "database".into(),
            message:
                "No user databases listed (server down or set XAMPP_TOOLBOX_DB_PASSWORD for root)"
                    .into(),
        });
    } else {
        findings.push(Finding {
            severity: FindingSeverity::Info,
            area: "database".into(),
            message: format!(
                "{} visible via SHOW DATABASES",
                crate::plural(install.detected_databases.len(), "user database")
            ),
        });
    }

    let wp = scan_wordpress_sites(&install.htdocs);
    findings.push(Finding {
        severity: FindingSeverity::Info,
        area: "wordpress".into(),
        message: format!(
            "{} with wp-config.php under htdocs",
            crate::plural(wp.len(), "WordPress site")
        ),
    });

    findings.push(Finding {
        severity: FindingSeverity::Info,
        area: "workspace".into(),
        message: format!("Work root: {}", layout.work_root.display()),
    });

    let cold_marker = work_root.join("mysql-data-recovery").join("ibdata1");
    if !cold_marker.is_file() {
        findings.push(Finding {
            severity: FindingSeverity::Warn,
            area: "cutover".into(),
            message: "No cold MariaDB snapshot yet (mysql-data-recovery/ibdata1). Live cutover restores \
                      mysql/data from a cold copy taken while MariaDB is stopped — run the wizard Cold DB \
                      snapshot step (or copy the datadir manually) before promoting; SQL dumps alone are not enough."
                .into(),
        });
    }

    if workflow.blockers.is_empty() {
        workflow.advance_to(crate::phase::Phase::Plan);
    }

    Ok(AuditReport {
        created_at: Utc::now(),
        install,
        workflow,
        findings,
    })
}

pub fn write_audit_report(report: &AuditReport, work_root: &Path) -> std::io::Result<PathBuf> {
    crate::safety_io::separate(&report.install.root, work_root)?;
    let _operation = crate::safety_io::operation_lock(work_root)?;
    let layout = WorkspaceLayout::new(work_root.to_path_buf());
    layout.ensure_dirs()?;
    let stamp = report.created_at.format("%Y%m%d-%H%M%S");
    let dir = layout.reports.join(format!("Audit-{stamp}"));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("audit-report.json");
    let json = serde_json::to_string_pretty(report)?;
    std::fs::write(&path, json)?;
    Ok(path)
}
