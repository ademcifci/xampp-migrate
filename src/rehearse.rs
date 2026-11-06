use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::backup::{resolve_latest_backup, LatestBackupPolicy};
use crate::discover::{discover, list_services_via_sc};
use crate::error::Result;
use crate::manifest::WorkspaceLayout;
use crate::ports::is_port_free;
use crate::stage::staged_xampp_root;
use crate::verify::verify_backup;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum CheckStatus {
    Pass,
    Review,
    Blocker,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RehearsalCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RehearsalReport {
    pub created_at: chrono::DateTime<Utc>,
    pub decision: String,
    pub report_path: PathBuf,
    pub checks: Vec<RehearsalCheck>,
}

pub struct RehearseOptions {
    pub work_root: PathBuf,
    pub production_root: PathBuf,
    pub staged_version: String,
    pub rollback_root: PathBuf,
}

pub fn run_rehearsal(opts: RehearseOptions) -> Result<RehearsalReport> {
    let mut checks = Vec::new();
    let staged = staged_xampp_root(&opts.work_root, &opts.staged_version);

    if opts.production_root.exists() {
        checks.push(check(
            "Production XAMPP",
            CheckStatus::Pass,
            opts.production_root.display().to_string(),
        ));
    } else {
        checks.push(check("Production XAMPP", CheckStatus::Blocker, "missing"));
    }

    if staged.is_dir() {
        checks.push(check(
            "Staged XAMPP",
            CheckStatus::Pass,
            staged.display().to_string(),
        ));
    } else {
        checks.push(check(
            "Staged XAMPP",
            CheckStatus::Blocker,
            "run stage first",
        ));
    }

    if opts.rollback_root.exists() {
        checks.push(check(
            "Rollback path free",
            CheckStatus::Blocker,
            format!("{} already exists", opts.rollback_root.display()),
        ));
    } else {
        checks.push(check(
            "Rollback path free",
            CheckStatus::Pass,
            format!("{} is available", opts.rollback_root.display()),
        ));
    }

    for rel in [
        "apache\\bin\\httpd.exe",
        "apache\\conf\\httpd.conf",
        "php\\php.exe",
        "mysql\\bin\\mysqld.exe",
    ] {
        let p = staged.join(rel);
        let ok = p.is_file();
        checks.push(check(
            format!("Staged {}", rel.replace('\\', "/")),
            if ok {
                CheckStatus::Pass
            } else {
                CheckStatus::Blocker
            },
            if ok {
                "present".to_string()
            } else {
                "missing".to_string()
            },
        ));
    }

    // Same rule as promote: only the backup latest-backup.json points at.
    match resolve_latest_backup(&opts.work_root, LatestBackupPolicy::PointerOnly) {
        Ok(Some(dir)) => {
            let v = verify_backup(&dir);
            checks.push(check(
                "Latest backup verify",
                if v.errors.is_empty() {
                    CheckStatus::Pass
                } else {
                    CheckStatus::Blocker
                },
                v.summary,
            ));
        }
        Ok(None) => checks.push(check(
            "Latest backup verify",
            CheckStatus::Blocker,
            "no backup folder (latest-backup.json missing or stale)",
        )),
        Err(e) => checks.push(check(
            "Latest backup verify",
            CheckStatus::Blocker,
            e.to_string(),
        )),
    }

    let isolated = opts
        .work_root
        .join("isolated-mariadb")
        .join("data")
        .join("mysql");
    checks.push(check(
        "Isolated MariaDB data",
        CheckStatus::Review,
        if isolated.is_dir() {
            "present; confirm imports and grants".to_string()
        } else {
            "not initialized (test db-init)".to_string()
        },
    ));

    for (port, label) in [
        (80, "production HTTP"),
        (443, "production HTTPS"),
        (3306, "production MariaDB"),
        (8080, "test Apache"),
        (3307, "test MariaDB"),
    ] {
        let free = is_port_free(port);
        checks.push(check(
            format!("Port {} ({})", port, label),
            CheckStatus::Info,
            if free {
                "free on 127.0.0.1".to_string()
            } else {
                "in use on 127.0.0.1".to_string()
            },
        ));
    }

    if let Ok(_install) = discover(Some(&opts.production_root)) {
        let needle = opts.production_root.to_string_lossy().to_lowercase();
        // A listing that failed isn't "0 services".
        match list_services_via_sc() {
            Ok(svcs) => {
                let count = svcs
                    .iter()
                    .filter(|s| s.image_path.to_lowercase().contains(&needle))
                    .count();
                checks.push(check(
                    "Windows services",
                    CheckStatus::Review,
                    format!("{count} service(s) reference production path"),
                ));
            }
            Err(e) => checks.push(check(
                "Windows services",
                CheckStatus::Review,
                format!("Windows services couldn't be listed ({e}); check which services use the production path by hand"),
            )),
        }
    }

    let blockers = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Blocker)
        .count();
    let decision = if blockers > 0 {
        "NO_GO"
    } else {
        "REVIEW_REQUIRED_BEFORE_CUTOVER"
    };

    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_path = WorkspaceLayout::new(opts.work_root.clone())
        .reports
        .join(format!("CutoverRehearsal-{stamp}"))
        .join("rehearsal-report.json");

    if let Some(parent) = report_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let report = RehearsalReport {
        created_at: Utc::now(),
        decision: decision.to_string(),
        report_path: report_path.clone(),
        checks,
    };
    std::fs::write(&report_path, serde_json::to_string_pretty(&report)?)?;
    Ok(report)
}

fn check(
    name: impl Into<String>,
    status: CheckStatus,
    detail: impl Into<String>,
) -> RehearsalCheck {
    RehearsalCheck {
        name: name.into(),
        status,
        detail: detail.into(),
    }
}
