use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::backup::{resolve_latest_backup, LatestBackupPolicy};
use crate::discover::{discover, list_services_via_sc};
use crate::error::Result;
use crate::manifest::WorkspaceLayout;
use crate::ports::port_holder;
use crate::stage::staged_xampp_root;
use crate::verify::{verify_backup, VerifyReport};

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
    crate::jobs::report_progress("Running cutover rehearsal checks");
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
        Ok(Some(dir)) => checks.push(backup_check(&verify_backup(&dir))),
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
        checks.push(check(
            format!("Port {} ({})", port, label),
            CheckStatus::Info,
            match port_holder(port) {
                None => "free (nothing listens on it on any address)".to_string(),
                Some(holder) => format!("in use by {holder}"),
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

/// The rule the cutover gates and the wizard apply: a full-install backup
/// whose integrity checks out (a failed database listing leaves no errors
/// but no integrity either).
fn backup_check(v: &VerifyReport) -> RehearsalCheck {
    if v.usable_for_full_upgrade(false) {
        check("Latest backup verify", CheckStatus::Pass, v.summary.clone())
    } else {
        check(
            "Latest backup verify",
            CheckStatus::Blocker,
            v.full_upgrade_refusal(),
        )
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A full-install backup whose database listing failed but whose
    /// individual exports succeeded has no errors, yet the gates refuse it.
    #[test]
    fn a_backup_the_gates_refuse_is_a_blocker_here_too() {
        let mut v = VerifyReport {
            backup_dir: "backup".into(),
            summary: "COMPLETE BACKUP VERIFIED".into(),
            database_checks: Vec::new(),
            file_copy_ok: Some(true),
            integrity_ok: false,
            errors: Vec::new(),
            full_install: true,
            excluded_databases: Vec::new(),
            check_kind: crate::verify::VerifyKind::Full,
            last_full_verification: None,
            caveats: Vec::new(),
        };
        assert!(!v.usable_for_full_upgrade(false));
        let refused = backup_check(&v);
        assert_eq!(refused.status, CheckStatus::Blocker);
        assert_eq!(refused.detail, v.full_upgrade_refusal());

        v.full_install = false;
        v.integrity_ok = true;
        let partial = backup_check(&v);
        assert_eq!(partial.status, CheckStatus::Blocker);
        assert!(
            partial.detail.contains("isn't a full-install backup"),
            "{}",
            partial.detail
        );

        v.full_install = true;
        assert_eq!(backup_check(&v).status, CheckStatus::Pass);
    }
}
