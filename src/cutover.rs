use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::backup::{resolve_latest_backup, LatestBackupPolicy};
use crate::discover::{discover, list_services_via_sc};
use crate::error::{MigrateError, Result};
use crate::isolate::run_validate;
use crate::manifest::WorkspaceLayout;
use crate::rehearse::{CheckStatus, RehearsalCheck};
use crate::services::{backup_services, service_backup_exists};
use crate::stage::staged_xampp_root;
use crate::verify::verify_backup;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CutoverPlan {
    pub created_at: chrono::DateTime<Utc>,
    pub production_root: PathBuf,
    pub staged_root: PathBuf,
    pub rollback_root: PathBuf,
    pub work_root: PathBuf,
    pub phases: Vec<CutoverPhase>,
    pub report_path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CutoverPhase {
    pub id: String,
    pub title: String,
    pub manual: bool,
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CutoverGatesReport {
    pub created_at: chrono::DateTime<Utc>,
    pub decision: String,
    pub blockers: u32,
    pub report_path: PathBuf,
    pub checks: Vec<RehearsalCheck>,
}

/// Which gate set to evaluate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateScope {
    /// Everything that can be true before the maintenance window. The cold
    /// DB snapshot can only be taken once production is stopped, so its
    /// absence is not a blocker here.
    PreFlight,
    /// The full set, including the cold snapshot (manual cutover readiness).
    Full,
}

pub const DECISION_NO_GO: &str = "NO_GO";

pub struct CutoverOptions {
    pub work_root: PathBuf,
    pub production_root: PathBuf,
    pub staged_version: String,
    pub rollback_root: PathBuf,
}

pub fn build_plan(opts: &CutoverOptions) -> Result<CutoverPlan> {
    let staged = staged_xampp_root(&opts.work_root, &opts.staged_version);
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_path = WorkspaceLayout::new(opts.work_root.clone())
        .reports
        .join(format!("CutoverPlan-{stamp}"))
        .join("cutover-plan.json");

    let phases = vec![
        phase(
            "A",
            "Rollback design and backup verification",
            true,
            &[
                "Verify logical SQL backups and file backup manifest",
                "Create verified cold copy of original MariaDB datadir (mysql stopped)",
                "Export Windows service registrations (cutover backup-services)",
                "Confirm rollback path is free",
            ],
        ),
        phase(
            "B",
            "Assemble production tree plan",
            true,
            &[
                "Review config packages under reports/ConfigPackage-*",
                "Plan htdocs and non-WordPress assets separately from staged defaults",
                "Never merge live mysql/data with candidate datadir",
            ],
        ),
        phase(
            "C",
            "Maintenance window — freeze and shutdown",
            true,
            &[
                "Stop writers; stop test Apache on 8080 and isolated DB on 3307/3309",
                "Stop production Apache then MariaDB via Service Control Manager",
                "If mysql will not stop cleanly, abort cutover",
            ],
        ),
        phase(
            "D",
            "Preserve original and deploy upgraded tree",
            true,
            &[
                "Move/rename production to rollback_root",
                "Populate production_root from approved assembly + overlays",
                "Apply Master/Apache/WordPress packages; verify hashes",
            ],
        ),
        phase(
            "E",
            "Offline final-path validation",
            true,
            &[
                "php -m / httpd -t on final paths",
                "MariaDB my.ini datadir and port 3306",
                "Remove staging-only WordPress guards and test URLs",
            ],
        ),
        phase(
            "F",
            "Start services and smoke test",
            true,
            &[
                "Start mysql then Apache",
                "HTTP/HTTPS and application smoke tests",
                "Keep rollback tree intact for acceptance period",
            ],
        ),
    ];

    if let Some(parent) = report_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let plan = CutoverPlan {
        created_at: Utc::now(),
        production_root: opts.production_root.clone(),
        staged_root: staged,
        rollback_root: opts.rollback_root.clone(),
        work_root: opts.work_root.clone(),
        phases,
        report_path: report_path.clone(),
    };
    crate::safety_io::atomic_write(
        &report_path,
        serde_json::to_string_pretty(&plan)?.as_bytes(),
    )?;
    Ok(plan)
}

pub fn run_gates(opts: &CutoverOptions) -> Result<CutoverGatesReport> {
    run_gates_scoped(opts, GateScope::Full)
}

pub fn run_gates_scoped(opts: &CutoverOptions, scope: GateScope) -> Result<CutoverGatesReport> {
    let mut checks = Vec::new();
    let staged = staged_xampp_root(&opts.work_root, &opts.staged_version);
    match crate::php_update::kept::preflight(&opts.production_root, &opts.work_root, &staged) {
        Ok(Some(note)) => push(&mut checks, "Kept PHP versions", CheckStatus::Review, note),
        Ok(None) => {}
        Err(e) => push(
            &mut checks,
            "Kept PHP versions",
            CheckStatus::Blocker,
            e.to_string(),
        ),
    }

    if let Some(message) =
        crate::phpmyadmin_update::inventory::downgrade_warning(&opts.production_root, &staged)
    {
        push(
            &mut checks,
            "phpMyAdmin version after the full upgrade",
            CheckStatus::Review,
            message,
        );
    }
    if let Some(message) = crate::mariadb_update::downgrade_blocker(&opts.production_root, &staged)
    {
        push(
            &mut checks,
            "MariaDB version after the full upgrade",
            CheckStatus::Blocker,
            message,
        );
    }
    if opts.production_root.is_dir() {
        push(
            &mut checks,
            "Production root",
            CheckStatus::Pass,
            opts.production_root.display().to_string(),
        );
        match crate::services::production_tree_block_reason(&opts.production_root, true) {
            Some(reason) => push(
                &mut checks,
                "Programs running from production",
                CheckStatus::Blocker,
                reason,
            ),
            None => push(
                &mut checks,
                "Programs running from production",
                CheckStatus::Pass,
                "only Apache and MariaDB",
            ),
        }
        match production_datadir_blocker(&opts.production_root) {
            Some(reason) => push(
                &mut checks,
                "MariaDB data folder",
                CheckStatus::Blocker,
                reason,
            ),
            None => push(
                &mut checks,
                "MariaDB data folder",
                CheckStatus::Pass,
                "mysql\\data",
            ),
        }
        match production_link_blocker(&opts.production_root) {
            Some(reason) => push(
                &mut checks,
                "Junctions and symbolic links",
                CheckStatus::Blocker,
                reason,
            ),
            None => push(
                &mut checks,
                "Junctions and symbolic links",
                CheckStatus::Pass,
                "none the upgrade would refuse",
            ),
        }
        match htdocs_limit_blocker(&opts.production_root) {
            Some(reason) => push(&mut checks, "htdocs size", CheckStatus::Blocker, reason),
            None => push(
                &mut checks,
                "htdocs size",
                CheckStatus::Pass,
                "within what Promote can check",
            ),
        }
    } else {
        push(
            &mut checks,
            "Production root",
            CheckStatus::Blocker,
            "missing",
        );
    }

    if let (true, Some(why)) = (
        staged.is_dir(),
        crate::stage::stage_incomplete_reason(&staged),
    ) {
        push(
            &mut checks,
            "Staged root",
            CheckStatus::Blocker,
            format!("not a finished stage: {why}; run stage again"),
        );
    } else if staged.is_dir() {
        push(
            &mut checks,
            "Staged root",
            CheckStatus::Pass,
            staged.display().to_string(),
        );
    } else {
        push(
            &mut checks,
            "Staged root",
            CheckStatus::Blocker,
            "run stage first",
        );
    }

    if opts.rollback_root.exists() {
        push(
            &mut checks,
            "Rollback destination",
            CheckStatus::Blocker,
            format!("{} exists", opts.rollback_root.display()),
        );
    } else {
        push(
            &mut checks,
            "Rollback destination",
            CheckStatus::Pass,
            "available",
        );
    }

    // Same rule as promote, so the gates can't pass a backup promote refuses.
    match resolve_latest_backup(&opts.work_root, LatestBackupPolicy::PointerOnly) {
        Ok(Some(dir)) => {
            let v = verify_backup(&dir);
            push(
                &mut checks,
                "Backup verify",
                if v.usable_for_full_upgrade(false) {
                    CheckStatus::Pass
                } else {
                    CheckStatus::Blocker
                },
                if v.usable_for_full_upgrade(false) {
                    if v.excluded_databases.is_empty() {
                        v.summary.clone()
                    } else {
                        format!(
                            "{} (excluded, confirmed corrupt: {})",
                            v.summary,
                            v.excluded_databases.join(", ")
                        )
                    }
                } else {
                    v.full_upgrade_refusal()
                },
            );
        }
        Ok(None) => {
            push(
                &mut checks,
                "Backup verify",
                CheckStatus::Blocker,
                "no backup (latest-backup.json missing or stale)",
            );
        }
        Err(e) => {
            push(
                &mut checks,
                "Backup verify",
                CheckStatus::Blocker,
                e.to_string(),
            );
        }
    }

    if service_backup_exists(&opts.work_root) {
        push(
            &mut checks,
            "Service backup",
            CheckStatus::Pass,
            "service-backup present",
        );
    } else {
        push(
            &mut checks,
            "Service backup",
            CheckStatus::Review,
            "run: xampp-toolbox cutover backup-services",
        );
    }

    let cold = opts.work_root.join("mysql-data-recovery").join("ibdata1");
    let (cold_status, cold_detail) = match (cold.is_file(), scope) {
        (true, _) => (
            CheckStatus::Review,
            "ibdata1 present under mysql-data-recovery",
        ),
        (false, GateScope::Full) => (CheckStatus::Blocker, "no cold snapshot; do not cut over"),
        (false, GateScope::PreFlight) => (
            CheckStatus::Info,
            "not taken yet; taken after production stops, and required by Promote",
        ),
    };
    push(
        &mut checks,
        "Cold DB snapshot marker",
        cold_status,
        cold_detail,
    );

    let isolate_attempted = staged.join("apache\\conf\\httpd.conf").is_file();
    let validate = run_validate(&opts.work_root, &opts.staged_version, &opts.production_root);
    let validate_status = if validate.is_ok() {
        CheckStatus::Pass
    } else if isolate_attempted {
        CheckStatus::Blocker
    } else {
        CheckStatus::Review
    };
    push(
        &mut checks,
        "Staged isolate validate",
        validate_status,
        match &validate {
            Ok(_) => "httpd -t and path checks passed".to_string(),
            Err(e) if isolate_attempted => format!("isolate was run but validate failed: {e}"),
            Err(_) => "run test isolate && test validate".to_string(),
        },
    );

    if latest_config_package(&opts.work_root).is_some() {
        push(
            &mut checks,
            "Config package",
            CheckStatus::Pass,
            "found under reports/",
        );
    } else {
        push(
            &mut checks,
            "Config package",
            CheckStatus::Review,
            "run config-package",
        );
    }

    let php = staged.join("php").join("php.exe");
    if php.is_file() {
        let expected = expected_php_prefix(&opts.staged_version);
        let mut ver_cmd = crate::platform::command(&php);
        ver_cmd.args(["-n", "-v"]);
        let ver =
            crate::platform::output_with_timeout(&mut ver_cmd, crate::platform::SHORT_TIMEOUT);
        let ok = ver
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&expected))
            .unwrap_or(false);
        push(
            &mut checks,
            "Staged PHP",
            if ok {
                CheckStatus::Pass
            } else {
                CheckStatus::Review
            },
            if ok {
                format!("{expected}x detected")
            } else {
                format!(
                    "expected {expected}x for XAMPP {}; check PHP version",
                    opts.staged_version
                )
            },
        );
    }

    let confidence = crate::production_endpoints::endpoint_confidence(&opts.production_root);
    if !confidence.apache_config_found {
        push(
            &mut checks,
            "Apache httpd.conf",
            CheckStatus::Review,
            "not found; Listen/port gates may be wrong",
        );
    } else if !confidence.apache_listen_parsed {
        push(
            &mut checks,
            "Apache Listen directives",
            CheckStatus::Review,
            "no Listen lines parsed; using default port 80 for checks only",
        );
    }
    if confidence.apache_includes_unresolved {
        let (status, detail) = match scope {
            GateScope::PreFlight => (
                CheckStatus::Blocker,
                "httpd.conf uses Include but no Listen directive was found in the main file or direct includes; confirm Apache ports manually before cutover",
            ),
            GateScope::Full => (
                CheckStatus::Blocker,
                "httpd.conf uses Include but no Listen directive was found; port checks may be wrong",
            ),
        };
        push(&mut checks, "Apache includes", status, detail);
    } else if confidence.apache_has_includes {
        push(
            &mut checks,
            "Apache includes",
            CheckStatus::Review,
            "httpd.conf uses Include; Listens were read from direct includes — confirm nested includes if you use them",
        );
    }
    if !confidence.mariadb_config_found {
        push(
            &mut checks,
            "MariaDB my.ini",
            CheckStatus::Review,
            "not found; using default port 3306 for checks only",
        );
    }
    if confidence.mariadb_needs_manual_review {
        push(
            &mut checks,
            "MariaDB config complexity",
            CheckStatus::Blocker,
            "!include or version-specific groups; confirm bind/port manually before cutover",
        );
    }

    for ep in crate::production_endpoints::parse_apache_listen_endpoints(&opts.production_root) {
        push(
            &mut checks,
            format!("Apache Listen {}", ep.port),
            CheckStatus::Info,
            if crate::production_endpoints::is_endpoint_in_use(&ep) {
                "in use (expected if production running)"
            } else {
                "free on configured bind address"
            }
            .to_string(),
        );
    }
    let db_ep = crate::production_endpoints::parse_mariadb_endpoint(&opts.production_root);
    push(
        &mut checks,
        format!("MariaDB port {}", db_ep.port),
        CheckStatus::Info,
        if crate::production_endpoints::is_endpoint_in_use(&db_ep) {
            "in use (expected if production running)"
        } else {
            "free on configured bind address"
        }
        .to_string(),
    );

    if let Ok(_install) = discover(Some(&opts.production_root)) {
        // A listing that failed isn't "0 registrations".
        let detail = match list_services_via_sc() {
            Ok(services) => format!(
                "{} referencing production path",
                crate::plural(crate::services::registrations_under_root(&services, &opts.production_root).len(), "registration")
            ),
            Err(e) => format!(
                "Windows services couldn't be listed ({e}); check which services use the production path by hand"
            ),
        };
        push(
            &mut checks,
            "Production services",
            CheckStatus::Review,
            detail,
        );
    }

    let blockers = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Blocker)
        .count();
    let decision = match (blockers > 0, scope) {
        (true, _) => DECISION_NO_GO,
        (false, GateScope::Full) => "GATES_CLEARED_FOR_MANUAL_CUTOVER",
        (false, GateScope::PreFlight) => "PREFLIGHT_CLEARED",
    };

    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_path = WorkspaceLayout::new(opts.work_root.clone())
        .reports
        .join(format!("CutoverGates-{stamp}"))
        .join("gates-report.json");

    if let Some(parent) = report_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let report = CutoverGatesReport {
        created_at: Utc::now(),
        decision: decision.to_string(),
        blockers: blockers as u32,
        report_path: report_path.clone(),
        checks,
    };
    crate::safety_io::atomic_write(
        &report_path,
        serde_json::to_string_pretty(&report)?.as_bytes(),
    )?;
    Ok(report)
}

/// Gates plus the policy message shown when operators ask why automated cutover
/// is not available.
pub fn cutover_automation_policy(opts: &CutoverOptions) -> Result<CutoverGatesReport> {
    run_gates(opts)
}

pub fn execute_cutover(opts: &CutoverOptions, approve: bool) -> Result<()> {
    let gates = run_gates(opts)?;
    if gates.decision == DECISION_NO_GO {
        return Err(MigrateError::GateBlocked(format!(
            "{}; see {}",
            crate::plural(gates.blockers as usize, "blocker"),
            gates.report_path.display()
        )));
    }
    if !approve {
        return Err(MigrateError::GateBlocked(
            "preview only: pass --approve to acknowledge manual cutover is still required".into(),
        ));
    }
    Err(MigrateError::GateBlocked(
        "Automated one-shot production cutover is not implemented. Gates passed — run the cutover wizard step-by-step \
         (`xampp-toolbox cutover wizard …`) or use automatic upgrade mode in the GUI; follow cutover-plan.json for the manual runbook."
            .into(),
    ))
}

/// Empty `names` = the Apache/MySQL services registered for
/// `production_root` (resolved by image path, so renamed services are
/// found); stock names only when there's no root to resolve against.
pub fn run_backup_services(
    work_root: &Path,
    production_root: Option<&Path>,
    names: Vec<String>,
) -> Result<crate::services::ServiceBackupReport> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work_root,
        "back up Windows service configs",
    )?;
    let names = match (names.is_empty(), production_root) {
        (true, Some(root)) => {
            let (apache, mysql) = crate::services::resolve_production_services(root)?;
            vec![apache, mysql]
        }
        _ => names,
    };
    backup_services(work_root, &names)
}

/// Every registered Windows service whose image path references
/// `production_root`, for the cutover wizard's `ReviewServiceRegistrations`
/// step. Mirrors the filter used by the "Production services" gate check
/// above, but returns the full list instead of just a count, so the
/// operator can see which registrations they're confirming.
///
/// Matched as paths on a folder boundary, so another install whose folder
/// name starts with production's (`D:\xampp-old`) isn't listed. A listing
/// that fails is an error, never "no services" (pass 33 L1).
pub fn list_production_service_registrations(
    production_root: &Path,
) -> Result<Vec<crate::discover::ServiceInfo>> {
    let services = list_services_via_sc().map_err(|e| {
        MigrateError::GateBlocked(format!(
            "Windows services couldn't be listed ({e}), so the registrations that use the \
             production folder can't be reviewed; retry, or check them by hand with sc.exe"
        ))
    })?;
    Ok(crate::services::registrations_under_root(
        &services,
        production_root,
    ))
}

fn latest_config_package(work_root: &Path) -> Option<PathBuf> {
    let reports = work_root.join("reports");
    if !reports.is_dir() {
        return None;
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(reports)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().starts_with("ConfigPackage-"))
                .unwrap_or(false)
        })
        .collect();
    dirs.sort();
    dirs.pop()
}

/// XAMPP for Windows versions track the bundled PHP version (XAMPP 8.2.12
/// ships PHP 8.2.12), so the staged build's major.minor is what `php -v`
/// should report: "PHP 8.2." for "8.2.12".
fn expected_php_prefix(staged_version: &str) -> String {
    let mut parts = staged_version.split('.');
    match (parts.next(), parts.next()) {
        (Some(major), Some(minor)) => format!("PHP {major}.{minor}."),
        _ => format!("PHP {staged_version}"),
    }
}

/// The full upgrade copies and restores `mysql\data` only: a `datadir` set
/// elsewhere in `my.ini` would be left out of the snapshot and the swap.
pub fn production_datadir_blocker(production_root: &Path) -> Option<String> {
    let mysql = production_root.join("mysql");
    let text = std::fs::read_to_string(mysql.join("bin").join("my.ini")).ok()?;
    let expected = mysql.join("data");
    if let Some(datadir) =
        crate::mariadb_update::ini::server_option(&text, "datadir").filter(|d| !d.is_empty())
    {
        let datadir = if Path::new(&datadir).is_absolute() {
            PathBuf::from(&datadir)
        } else {
            mysql.join(&datadir)
        };
        let same = matches!(
            (crate::safety_io::normalized(&datadir), crate::safety_io::normalized(&expected)),
            (Ok(a), Ok(b)) if a == b
        );
        if !same {
            return Some(format!(
                "my.ini keeps MariaDB's data in {}, not {}. The full upgrade only copies and restores \
                 mysql\\data, so that data would be left out; move it into mysql\\data or upgrade by hand.",
                datadir.display(),
                expected.display()
            ));
        }
    }
    let outside = crate::mariadb_update::inventory::data_outside_datadir(production_root);
    (!outside.is_empty()).then(|| {
        format!(
            "my.ini keeps some of MariaDB's files outside {} ({}). The full upgrade only copies and \
             restores mysql\\data, so the new version would open those files in place and rolling back \
             couldn't restore them; move them into mysql\\data or upgrade by hand.",
            expected.display(),
            outside.join(", ")
        )
    })
}

/// Junctions or symlinks in production that the full upgrade's copies refuse.
pub fn production_link_blocker(production_root: &Path) -> Option<String> {
    root_link_blocker(production_root, "XAMPP folder").or_else(|| {
        link_blocker(
            production_root,
            "the full upgrade doesn't copy",
            "before upgrading",
        )
    })
}

/// Whether `path` itself is a junction, symbolic link or other reparse
/// point (not what it points to).
pub fn is_link(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    false
}

/// A production folder (or the folder a rollback copy goes into) that is
/// itself a link: the free-space check follows it to the target's drive, but
/// promote renames the link and writes a real folder in its place, so the
/// sites and databases would silently move to the link's drive, and finalize
/// would delete only the link (pass 30 L2).
pub fn root_link_blocker(path: &Path, what: &str) -> Option<String> {
    is_link(path).then(|| {
        format!(
            "the {what} {} is a junction or symbolic link. The full upgrade renames folders, so it would move the \
             link rather than the install it points to; run it on the real folder ({}) instead",
            path.display(),
            crate::safety_io::normalized(path)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "where the link points".into())
        )
    })
}

/// The same for a file backup: robocopy skips links without counting them
/// as failed, so the backup would leave out what they point to.
pub fn backup_link_blocker(production_root: &Path) -> Option<String> {
    link_blocker(
        production_root,
        "a file backup can't include",
        "before backing up the files (or back up the databases only)",
    )
}

fn link_blocker(production_root: &Path, what: &str, when: &str) -> Option<String> {
    const SHOWN: usize = 5;
    match crate::jobs::production_links(production_root, SHOWN) {
        Ok(found) if found.is_empty() => None,
        Ok(found) => Some(format!(
            "{what} these junctions or symbolic links in your XAMPP folder: {}{}. Links inside htdocs that \
             point to another folder in the same htdocs (such as npm, Yarn or pnpm workspace links) are \
             fine and are made again after the copy; these point outside htdocs, sit outside htdocs, or \
             point back to a folder that holds them. Move what they point to into htdocs, or remove \
             them, {when}.",
            found
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
            if found.len() == SHOWN {
                " (and maybe more)"
            } else {
                ""
            }
        )),
        Err(e) => Some(format!(
            "couldn't check the XAMPP folder for junctions or symbolic links: {e}"
        )),
    }
}

/// htdocs beyond what Promote can reconcile (files or depth). Promote runs
/// with production stopped, so this has to block before the stop.
pub fn htdocs_limit_blocker(production_root: &Path) -> Option<String> {
    let (depth, files) = crate::file_inventory::htdocs_reconcile_limits();
    htdocs_limit_blocker_with(production_root, depth, files)
}

fn htdocs_limit_blocker_with(production_root: &Path, depth: usize, files: usize) -> Option<String> {
    match crate::file_inventory::scan_htdocs_for_promote(&production_root.join("htdocs"), depth, files) {
        Ok(scan) if scan.risk_label() == "over_limit" => Some(format!(
            "htdocs is larger than the full upgrade is set to check while your sites are stopped: {}. \
             Raise the limit in Settings → Promote / htdocs reconcile limits (up to 2,000,000 files and \
             64 levels; a larger htdocs can mean a longer outage of unknown duration), or \
             move sites you no longer use out of htdocs. The command-line tool reads \
             XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES and XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH",
            if scan.over_file_limit {
                format!("more than {files} files (the limit is {files})")
            } else {
                format!("deeper than {depth} folder levels (the limit is {depth})")
            }
        )),
        Ok(_) => None,
        Err(e) => Some(format!("couldn't check htdocs before the upgrade: {e}")),
    }
}

fn phase(id: &str, title: &str, manual: bool, steps: &[&str]) -> CutoverPhase {
    CutoverPhase {
        id: id.to_string(),
        title: title.to_string(),
        manual,
        steps: steps.iter().map(|s| s.to_string()).collect(),
    }
}

fn push(
    checks: &mut Vec<RehearsalCheck>,
    name: impl Into<String>,
    status: CheckStatus,
    detail: impl Into<String>,
) {
    checks.push(RehearsalCheck {
        name: name.into(),
        status,
        detail: detail.into(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(tag: &str) -> CutoverOptions {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let work_root = std::env::temp_dir().join(format!("xampp-toolbox-gates-{tag}-{nanos}"));
        std::fs::create_dir_all(&work_root).unwrap();
        CutoverOptions {
            production_root: work_root.join("fake-production-does-not-exist"),
            rollback_root: work_root.join("fake-rollback-does-not-exist"),
            staged_version: "9.9.9".into(),
            work_root,
        }
    }

    fn snapshot_check(report: &CutoverGatesReport) -> &RehearsalCheck {
        report
            .checks
            .iter()
            .find(|c| c.name == "Cold DB snapshot marker")
            .unwrap()
    }

    fn fake_production(tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("xampp-layout-{tag}-{:016x}", rand::random::<u64>()));
        for dir in ["mysql/bin", "mysql/data", "htdocs/site", "apache/conf"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        root
    }

    #[test]
    fn a_data_folder_outside_mysql_data_blocks_the_full_upgrade() {
        let root = fake_production("datadir");
        let ini = root.join("mysql/bin/my.ini");
        assert_eq!(production_datadir_blocker(&root), None, "no my.ini");
        let inside = root.join("mysql/data").to_string_lossy().replace('\\', "/");
        std::fs::write(&ini, format!("[mysqld]\ndatadir=\"{inside}\"\n")).unwrap();
        assert_eq!(production_datadir_blocker(&root), None);
        std::fs::write(&ini, "[mysqld]\ndatadir=\"E:/mariadb-data\"\n").unwrap();
        assert!(production_datadir_blocker(&root)
            .unwrap()
            .contains("E:/mariadb-data"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Pass 30 L2: a production folder that is itself a junction is refused;
    /// the real folder it points to is not.
    #[cfg(windows)]
    #[test]
    fn a_production_folder_that_is_itself_a_junction_is_refused() {
        let real = fake_production("root-junction");
        let link = real.with_file_name(format!(
            "{}-link",
            real.file_name().unwrap().to_string_lossy()
        ));
        let made = crate::platform::command("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .status()
            .expect("mklink /J");
        assert!(made.success(), "junction fixture");
        assert!(is_link(&link) && !is_link(&real));
        let reason = production_link_blocker(&link).expect("the junction is refused");
        assert!(reason.contains("junction or symbolic link"), "{reason}");
        assert_eq!(production_link_blocker(&real), None);
        // Removing a junction removes only the link.
        std::fs::remove_dir(&link).unwrap();
        let _ = std::fs::remove_dir_all(&real);
    }

    /// npm/pnpm workspace links: inside htdocs, to another htdocs folder.
    #[cfg(windows)]
    #[test]
    fn workspace_junctions_inside_htdocs_dont_block_the_upgrade_or_the_backup() {
        let root = fake_production("workspace-links");
        let htdocs = root.join("htdocs");
        let pkg = htdocs.join(r"site\packages\shared");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("index.js"), "module.exports = 1;\n").unwrap();
        let scope = htdocs.join(r"site\node_modules\@me");
        std::fs::create_dir_all(&scope).unwrap();
        // A top-level one too: the promote's entry check must pass over it.
        for (at, to) in [
            (scope.join("shared"), pkg.clone()),
            (htdocs.join("shared-top"), pkg.clone()),
        ] {
            let made = crate::platform::command("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(&at)
                .arg(&to)
                .status()
                .expect("mklink /J");
            assert!(made.success(), "junction fixture");
        }
        assert_eq!(production_link_blocker(&root), None);
        assert_eq!(backup_link_blocker(&root), None);
        assert_eq!(htdocs_limit_blocker(&root), None);
        // The promote's checks against a copy that lacks the links (robocopy
        // /XJ leaves them out) find nothing missing.
        let copy = root.with_file_name(format!(
            "{}-copy",
            root.file_name().unwrap().to_string_lossy()
        ));
        let copied_pkg = copy.join(r"htdocs\site\packages\shared");
        std::fs::create_dir_all(&copied_pkg).unwrap();
        std::fs::copy(pkg.join("index.js"), copied_pkg.join("index.js")).unwrap();
        let missing = crate::file_inventory::FileInventory::htdocs_missing_from_preview(
            &htdocs,
            &copy.join("htdocs"),
            64,
            1_000,
        )
        .unwrap();
        assert!(missing.is_empty(), "{missing:?}");
        // And they're made again in the copy.
        let (links, other) = crate::htdocs_links::scan(&htdocs).unwrap();
        assert!(other.is_empty(), "{other:?}");
        assert_eq!(links.len(), 2);
        crate::htdocs_links::recreate(&copy.join("htdocs"), &links).unwrap();
        assert!(copy
            .join(r"htdocs\site\node_modules\@me\shared\index.js")
            .is_file());
        assert!(copy.join(r"htdocs\shared-top\index.js").is_file());
        let _ = std::fs::remove_dir_all(&copy);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn junctions_anywhere_the_upgrade_copies_are_reported() {
        let root = fake_production("links");
        let target = root.with_file_name(format!(
            "{}-target",
            root.file_name().unwrap().to_string_lossy()
        ));
        std::fs::create_dir_all(&target).unwrap();
        assert_eq!(production_link_blocker(&root), None);
        // Deeper than the backup's shallow scan, but inside htdocs.
        // Backslashes only: mklink reads "/site" as a switch.
        let deep = ["htdocs", "site", "a", "b", "c"]
            .iter()
            .fold(root.clone(), |p, part| p.join(part));
        std::fs::create_dir_all(&deep).unwrap();
        let made = crate::platform::command("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(deep.join("linked"))
            .arg(&target)
            .status()
            .expect("mklink /J");
        assert!(
            made.success() && deep.join("linked").is_dir(),
            "junction fixture"
        );
        let reason = production_link_blocker(&root).unwrap();
        assert!(reason.contains("linked"), "{reason}");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn a_junction_deeper_than_any_shallow_scan_still_blocks_the_file_backup() {
        let root = fake_production("deep-links");
        let target = root.with_file_name(format!(
            "{}-target",
            root.file_name().unwrap().to_string_lossy()
        ));
        std::fs::create_dir_all(&target).unwrap();
        // Outside htdocs and five levels down: robocopy /XJ would skip it.
        let deep = ["php", "pear", "a", "b", "c"]
            .iter()
            .fold(root.clone(), |p, part| p.join(part));
        std::fs::create_dir_all(&deep).unwrap();
        let made = crate::platform::command("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(deep.join("vendor-link"))
            .arg(&target)
            .status()
            .expect("mklink /J");
        assert!(made.success(), "junction fixture");
        let reason = backup_link_blocker(&root).unwrap();
        assert!(reason.contains("vendor-link"), "{reason}");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn htdocs_over_the_promote_limits_blocks_before_anything_stops() {
        let root = fake_production("htdocs-limit");
        let site = root.join("htdocs").join("site");
        std::fs::create_dir_all(site.join("a").join("b")).unwrap();
        for n in 0..4 {
            std::fs::write(site.join(format!("f{n}.php")), b"x").unwrap();
        }
        assert_eq!(htdocs_limit_blocker_with(&root, 12, 10), None);
        let files = htdocs_limit_blocker_with(&root, 12, 3).unwrap();
        assert!(files.contains("more than 3 files"), "{files}");
        // The way through is named where a GUI user can find it.
        assert!(
            files.contains("Settings → Promote / htdocs reconcile limits"),
            "{files}"
        );
        assert!(htdocs_limit_blocker_with(&root, 2, 100)
            .unwrap()
            .contains("deeper than 2 folder levels"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_snapshot_blocks_full_gates_but_not_preflight() {
        let o = opts("scope");
        let full = run_gates_scoped(&o, GateScope::Full).unwrap();
        let pre = run_gates_scoped(&o, GateScope::PreFlight).unwrap();
        assert_eq!(snapshot_check(&full).status, CheckStatus::Blocker);
        assert_eq!(snapshot_check(&pre).status, CheckStatus::Info);
        assert_eq!(pre.blockers + 1, full.blockers);
        let _ = std::fs::remove_dir_all(&o.work_root);
    }

    #[test]
    fn php_check_follows_the_staged_version() {
        assert_eq!(expected_php_prefix("8.2.12"), "PHP 8.2.");
        assert_eq!(expected_php_prefix("8.1.25"), "PHP 8.1.");
        // "PHP 8.2." must not match "PHP 8.20.x".
        assert!(!"PHP 8.20.1 (cli)".contains(&expected_php_prefix("8.2.12")));
    }

    #[test]
    fn preflight_still_no_go_on_other_blockers() {
        let o = opts("preflight-no-go");
        let pre = run_gates_scoped(&o, GateScope::PreFlight).unwrap();
        assert_eq!(pre.decision, DECISION_NO_GO);
        assert!(pre
            .checks
            .iter()
            .any(|c| c.name == "Production root" && c.status == CheckStatus::Blocker));
        let _ = std::fs::remove_dir_all(&o.work_root);
    }
}
