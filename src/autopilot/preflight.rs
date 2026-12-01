//! Pre-flight checks shown before the preparation phase starts (installer
//! page 6). Read-only: nothing here changes production. A `Fail` blocks
//! starting; a `Warn` needs the operator's acknowledgement.

use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::discover::ServiceInfo;
use crate::error::Result;

use super::prepare::validate_inputs;
use super::run::{AutopilotInputs, Secrets};

const GIB: u64 = 1024 * 1024 * 1024;
/// Margin on top of the estimate, per docs/AUTOMATED_MODE_PLAN.md §6.4.
const DISK_MARGIN_PERCENT: u64 = 20;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightCheck {
    pub id: String,
    pub title: String,
    pub status: CheckStatus,
    pub detail: String,
}

impl PreflightCheck {
    fn new(id: &str, title: &str, status: CheckStatus, detail: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            status,
            detail: detail.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightReport {
    pub checks: Vec<PreflightCheck>,
}

impl PreflightReport {
    pub fn blocked(&self) -> bool {
        self.checks.iter().any(|c| c.status == CheckStatus::Fail)
    }

    pub fn warnings(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == CheckStatus::Warn)
            .count()
    }
}

/// Runs every check. Slow parts (audit, folder sizes) report progress and
/// honour cancellation through the current job.
pub fn run_preflight(inputs: &AutopilotInputs, secrets: &Secrets) -> Result<PreflightReport> {
    let mut checks = Vec::new();
    if let Err(e) = validate_inputs(inputs) {
        // The other checks all assume the folders make sense.
        checks.push(PreflightCheck::new(
            "folders",
            "Folders",
            CheckStatus::Fail,
            e.to_string(),
        ));
        return Ok(PreflightReport { checks });
    }
    checks.push(folders_check(inputs));
    match crate::php_update::kept::preflight(
        &inputs.production_root,
        &inputs.work_root,
        &crate::stage::staged_xampp_root(&inputs.work_root, &inputs.staged_version),
    ) {
        Ok(Some(note)) => checks.push(PreflightCheck::new(
            "kept_php",
            "Kept PHP versions",
            CheckStatus::Warn,
            note,
        )),
        Ok(None) => {}
        Err(e) => checks.push(PreflightCheck::new(
            "kept_php",
            "Kept PHP versions",
            CheckStatus::Fail,
            e.to_string(),
        )),
    }
    if let Some(check) = leftover_old_install_check(&inputs.rollback_root) {
        checks.push(check);
    }
    if let Some(check) = retained_component_copies_check(&inputs.production_root) {
        checks.push(check);
    }
    checks.push(PreflightCheck::new(
        "production_reads",
        "Production folder access",
        CheckStatus::Pass,
        "Preparation reads your XAMPP folder for audit, backup, and downtime estimates; \
         it does not modify production until you authorize cutover.",
    ));

    crate::jobs::report_progress("Checking ports");
    let ours = OurTestStack {
        database: crate::test_db::isolated_test_db_is_running(&inputs.work_root),
        web: crate::apache_smoke::test_apache_is_running(&inputs.work_root),
    };
    checks.extend(port_checks_for_production(&inputs.production_root, ours));

    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Looking for the XAMPP Windows services");
    let services = crate::discover::list_services_via_sc().unwrap_or_default();
    checks.push(services_check(&services, &inputs.production_root));
    checks.push(admin_check(crate::elevation::process_is_elevated()));

    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Checking the layout of your XAMPP folder");
    checks.push(
        match crate::cutover::production_datadir_blocker(&inputs.production_root) {
            Some(reason) => {
                PreflightCheck::new("datadir", "MariaDB data folder", CheckStatus::Fail, reason)
            }
            None => PreflightCheck::new(
                "datadir",
                "MariaDB data folder",
                CheckStatus::Pass,
                "In mysql\\data, where the upgrade copies it from.",
            ),
        },
    );
    checks.push(
        match crate::cutover::production_link_blocker(&inputs.production_root) {
            Some(reason) => PreflightCheck::new(
                "links",
                "Junctions and symbolic links",
                CheckStatus::Fail,
                reason,
            ),
            None => PreflightCheck::new(
                "links",
                "Junctions and symbolic links",
                CheckStatus::Pass,
                "None that the upgrade would refuse to copy.",
            ),
        },
    );
    checks.push(
        match crate::cutover::htdocs_limit_blocker(&inputs.production_root) {
            Some(reason) => {
                PreflightCheck::new("htdocs_size", "Size of htdocs", CheckStatus::Fail, reason)
            }
            None => PreflightCheck::new(
                "htdocs_size",
                "Size of htdocs",
                CheckStatus::Pass,
                "Within what the swap can check while your sites are stopped.",
            ),
        },
    );

    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Auditing the current install");
    checks.push(audit_check(inputs, secrets));
    if let Some(check) = php_security_check(inputs) {
        checks.push(check);
    }
    if let Some(check) = mariadb_security_check(inputs) {
        checks.push(check);
    }
    if let Some(check) = php_downgrade_check(inputs) {
        checks.push(check);
    }
    if let Some(message) = crate::phpmyadmin_update::inventory::downgrade_warning(
        &inputs.production_root,
        &crate::stage::staged_xampp_root(&inputs.work_root, &inputs.staged_version),
    ) {
        checks.push(PreflightCheck::new(
            "phpmyadmin_downgrade",
            "phpMyAdmin version after the upgrade",
            CheckStatus::Warn,
            message,
        ));
    }
    if let Some(check) = mariadb_downgrade_check(inputs) {
        checks.push(check);
    }
    if let Some(check) = tomcat_downgrade_check(inputs) {
        checks.push(check);
    }
    if let Some(check) = extra_components_check(inputs) {
        checks.push(check);
    }
    if let Some(check) = mailpit_check(inputs) {
        checks.push(check);
    }

    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Measuring the current install to estimate disk space");
    let datadir = crate::disk::dir_size(&inputs.production_root.join("mysql").join("data"));
    let files = crate::disk::dir_size(&inputs.production_root).saturating_sub(datadir);
    let same = crate::disk::same_drive(&inputs.work_root, &inputs.production_root);
    let staged_tree = crate::stage::estimated_staged_tree_bytes(
        &inputs.work_root,
        &inputs.staged_version,
        inputs.archive_path.as_deref(),
    );
    checks.extend(disk_checks(
        crate::disk::free_space(&inputs.work_root),
        crate::disk::free_space(&inputs.production_root),
        same,
        files,
        datadir,
        staged_tree,
    ));

    Ok(PreflightReport { checks })
}

/// The full upgrade would replace a newer MariaDB with the package's older
/// one. Checked here, before the backup, so the run stops in seconds instead
/// of after a full backup. A finished stage is read directly; otherwise the
/// version is read from the package itself. When it can't be read, this
/// warns rather than passing: the same check runs again after staging.
fn mariadb_downgrade_check(inputs: &AutopilotInputs) -> Option<PreflightCheck> {
    const ID: &str = "mariadb_downgrade";
    const TITLE: &str = "MariaDB version after the upgrade";
    let installed = crate::mariadb_update::installed_version(&inputs.production_root);
    downgrade_check_from(installed.as_ref(), package_mariadb(inputs))
        .map(|(status, message)| PreflightCheck::new(ID, TITLE, status, message))
}

/// The MariaDB the full upgrade would install: the finished stage's, or the
/// package's when nothing is staged yet.
fn package_mariadb(
    inputs: &AutopilotInputs,
) -> std::result::Result<crate::mariadb_update::MariaDbVersion, String> {
    let staged_root = crate::stage::staged_xampp_root(&inputs.work_root, &inputs.staged_version);
    match crate::mariadb_update::installed_version(&staged_root) {
        Some(staged) => Ok(staged),
        None => crate::stage::bundled_mariadb_version(
            &inputs.work_root,
            &inputs.staged_version,
            inputs.archive_path.as_deref(),
        ),
    }
}

/// FileZilla, Mercury and Tomcat: not managed by XAMPP Toolbox, replaced by
/// the new XAMPP's copies in a full upgrade. Never fails; warns when any is
/// out of date, unreadable, running or set up as a service. Read-only.
fn extra_components_check(inputs: &AutopilotInputs) -> Option<PreflightCheck> {
    use crate::extra_components as extra;
    let work = Some(inputs.work_root.as_path());
    let found = extra::detect_with(&inputs.production_root, work);
    if found.is_empty() {
        return None;
    }
    let staged_root = crate::stage::staged_xampp_root(&inputs.work_root, &inputs.staged_version);
    let staged = staged_root
        .is_dir()
        .then(|| extra::detect_with(&staged_root, work));
    let running = extra::running(&inputs.production_root, &found);
    let (mut status, mut detail) = extra_components_detail(
        &found,
        staged
            .as_deref()
            .map(|s| (inputs.staged_version.as_str(), s)),
        &running,
    );
    if let Some(problem) = extra::override_problem(&inputs.work_root) {
        if status == CheckStatus::Pass {
            status = CheckStatus::Warn;
        }
        detail = format!("{detail} {problem}");
    }
    Some(PreflightCheck::new(
        "extra_components",
        "FileZilla, Mercury and Tomcat",
        status,
        detail,
    ))
}

/// Mailpit, when this app set it up: carried into the new install, so this
/// says what it is now and what happens. Warns while it is running (it
/// should be stopped before the swap). Read-only.
fn mailpit_check(inputs: &AutopilotInputs) -> Option<PreflightCheck> {
    use crate::mailpit_update as mp;
    let note = mp::carry::preflight_note(&inputs.production_root)?;
    let summary = mp::summary::read(&inputs.production_root, &inputs.work_root, true);
    let running = summary.as_ref().is_some_and(|s| s.running == Some(true));
    let mut detail = summary.map(|s| s.text).unwrap_or_default();
    if !detail.is_empty() {
        detail.push(' ');
    }
    detail.push_str(&note);
    if running {
        detail.push_str(
            " Mailpit is running. Stop it before upgrading (Components, then Mailpit test mail, Stop).",
        );
    }
    Some(PreflightCheck::new(
        "mailpit",
        "Mailpit",
        if running {
            CheckStatus::Warn
        } else {
            CheckStatus::Pass
        },
        detail,
    ))
}

/// Pure builder for [`extra_components_check`], so it can be tested without
/// services or a staged tree.
fn extra_components_detail(
    found: &[crate::extra_components::ExtraComponent],
    staged: Option<(&str, &[crate::extra_components::ExtraComponent])>,
    running: &[crate::extra_components::RunningExtra],
) -> (CheckStatus, String) {
    use crate::extra_components::ExtraStatus;
    let mut warn = !running.is_empty();
    let mut parts = Vec::new();
    for c in found {
        warn |= c.status != ExtraStatus::Current;
        let shown = match &c.version {
            Some(v) => format!("{} {v}", c.name),
            None => format!("{} (version unknown)", c.name),
        };
        parts.push(format!("{shown}: {}", c.note));
        if let Some((staged_version, staged_found)) = staged {
            match staged_found.iter().find(|s| s.id == c.id) {
                Some(s) => match &s.version {
                    Some(v) => parts.push(format!(
                        "After the upgrade it will be {v} (from XAMPP {staged_version})."
                    )),
                    None => parts.push(format!(
                        "XAMPP {staged_version} includes it, but its version couldn't be read."
                    )),
                },
                None => parts.push(format!(
                    "XAMPP {staged_version} doesn't include it, so its folder is left in the rollback folder."
                )),
            }
        }
        if let Some(r) = running.iter().find(|r| r.id == c.id) {
            let what = match (r.processes.is_empty(), r.services.is_empty()) {
                (false, true) => format!("is running ({})", r.processes.join(", ")),
                (true, false) => {
                    format!("is set up as a Windows service ({})", r.services.join(", "))
                }
                _ => format!(
                    "is running ({}) and set up as a Windows service ({})",
                    r.processes.join(", "),
                    r.services.join(", ")
                ),
            };
            parts.push(format!(
                "{} {what}. Close it before upgrading. If you don't use it, set its service to \
                 Disabled; an out-of-date FTP or mail server shouldn't stay reachable.",
                c.name
            ));
        }
    }
    parts.push("XAMPP Toolbox doesn't update these; it only reports them.".into());
    (
        if warn {
            CheckStatus::Warn
        } else {
            CheckStatus::Pass
        },
        parts.join(" "),
    )
}

/// Blockers that no choice on the page where a preparation stopped can
/// clear, in plain words, each naming where to go instead. Today: the full
/// upgrade would replace a newer MariaDB with the package's older one. Empty
/// when none is known (including when a version can't be read: the gates
/// still check).
pub fn standing_blockers(inputs: &AutopilotInputs) -> Vec<String> {
    let installed = crate::mariadb_update::installed_version(&inputs.production_root);
    match (installed, package_mariadb(inputs)) {
        (Some(installed), Ok(package)) if package < installed => {
            vec![standing_downgrade_message(&installed, &package)]
        }
        _ => Vec::new(),
    }
}

fn standing_downgrade_message(
    installed: &crate::mariadb_update::MariaDbVersion,
    package: &crate::mariadb_update::MariaDbVersion,
) -> String {
    format!(
        "The full upgrade can't run on this install: your MariaDB {installed} is newer than the \
         {package} in this XAMPP package. Use 'Update part of XAMPP' instead."
    )
}

fn downgrade_check_from(
    installed: Option<&crate::mariadb_update::MariaDbVersion>,
    bundled: std::result::Result<crate::mariadb_update::MariaDbVersion, String>,
) -> Option<(CheckStatus, String)> {
    let later =
        "It is checked again after the package is unpacked, and the run stops there if the \
                 package's MariaDB is older than yours.";
    match (installed, bundled) {
        (Some(installed), Ok(bundled)) => {
            crate::mariadb_update::downgrade_message(installed, &bundled)
                .map(|message| (CheckStatus::Fail, message))
        }
        (None, Ok(_)) => Some((
            CheckStatus::Warn,
            format!("Your installed MariaDB version couldn't be read, so it isn't known yet whether the package's would be older. {later}"),
        )),
        (_, Err(why)) => Some((
            CheckStatus::Warn,
            format!("The MariaDB version in the XAMPP package couldn't be checked before the backup: {why}. {later}"),
        )),
    }
}

/// An old install an earlier finalize set aside (next to the rollback
/// folder, renamed with `DELETING_PREFIX`) but couldn't finish deleting.
/// Nothing uses it; it only takes space.
fn leftover_old_install_check(rollback_root: &Path) -> Option<PreflightCheck> {
    let parent = rollback_root.parent()?;
    crate::component_swap::leftover_warning(parent).map(|message| {
        PreflightCheck::new(
            "leftover_old_install",
            "Old install still being deleted",
            CheckStatus::Warn,
            message,
        )
    })
}

/// Copies an earlier component update kept inside the install. They aren't
/// backed up and would end up only in the rollback folder, so they block
/// (the promote refuses them too).
fn retained_component_copies_check(production_root: &Path) -> Option<PreflightCheck> {
    let detail = match crate::component_swap::retained_component_dirs(production_root) {
        Ok(dirs) if dirs.is_empty() => return None,
        Ok(dirs) => crate::component_swap::retained_component_dirs_message(&dirs),
        Err(e) => format!(
            "couldn't list {} to look for copies kept by earlier updates ({e})",
            production_root.display()
        ),
    };
    Some(PreflightCheck::new(
        "retained_component_copies",
        "Copies kept by earlier updates",
        CheckStatus::Fail,
        detail,
    ))
}

fn folders_check(inputs: &AutopilotInputs) -> PreflightCheck {
    if crate::disk::same_drive(&inputs.work_root, &inputs.production_root) {
        PreflightCheck::new(
            "folders",
            "Folders",
            CheckStatus::Pass,
            "The folders can be used",
        )
    } else {
        PreflightCheck::new(
            "folders",
            "Folders",
            CheckStatus::Warn,
            "The work folder is on a different drive from XAMPP. That works, but copying the new \
             version into place during the upgrade can take longer.",
        )
    }
}

/// Which parts of this tool's own test stack are still running from an
/// earlier run. The first preparation task stops them.
#[derive(Debug, Clone, Copy, Default)]
pub struct OurTestStack {
    pub database: bool,
    pub web: bool,
}

/// Production should be running (the backup exports from it); the test
/// stack's ports must be free, except where this tool's own leftover test
/// stack holds them.
pub fn port_checks_for_production(
    production_root: &Path,
    ours: OurTestStack,
) -> Vec<PreflightCheck> {
    let db_ep = crate::production_endpoints::parse_mariadb_endpoint(production_root);
    let db_listening = crate::ports::is_production_mariadb_listening(production_root);
    let production_db = if !db_listening {
        PreflightCheck::new(
            "production_db",
            "Current database server",
            CheckStatus::Fail,
            format!(
                "Nothing is answering on MariaDB port {} (from my.ini). Start MariaDB (for example \
                 from the XAMPP Control Panel): the backup exports your databases from it.",
                db_ep.port
            ),
        )
    } else {
        PreflightCheck::new(
            "production_db",
            "Current database server",
            CheckStatus::Pass,
            format!(
                "Port {} is in use, as expected while the current MariaDB is running",
                db_ep.port
            ),
        )
    };

    let web_port = crate::ports::production_apache_primary_port(production_root);
    let web_listening = crate::ports::is_production_apache_listening(production_root);
    let production_web = if !web_listening {
        PreflightCheck::new(
            "production_web",
            "Current web server",
            CheckStatus::Warn,
            format!(
                "Nothing is answering on Apache's listen ports (primary {}). \
                 Preparation doesn't need Apache, but the sites can't be checked before and after \
                 the upgrade unless it's running.",
                web_port
            ),
        )
    } else {
        PreflightCheck::new(
            "production_web",
            "Current web server",
            CheckStatus::Pass,
            format!(
                "Apache listen port {} (or another configured Listen) is in use, as expected \
                 while production is running",
                web_port
            ),
        )
    };

    let holders = std::cell::RefCell::new(std::collections::BTreeMap::new());
    let holder = |p: u16| {
        holders
            .borrow_mut()
            .entry(p)
            .or_insert_with(|| crate::ports::port_holder(p))
            .clone()
    };
    let is_free = |p: u16| holder(p).is_none();
    // Read once, and only if a test port turns out to be unusable.
    let ranges = std::cell::OnceCell::new();
    let reserved = |p: u16| {
        if !holder(p).is_some_and(|h| h.starts_with("Windows itself")) {
            return None;
        }
        crate::ports::reserved_range_for(
            ranges.get_or_init(crate::ports::windows_reserved_ranges),
            p,
        )
    };
    let apache_ports = production_apache_ports(production_root);
    let test_ports = test_ports_check_with_holder(
        &is_free,
        &reserved,
        &holder,
        ours,
        &apache_ports,
        db_ep.port,
    );
    let standard_ports = standard_ports_check(&apache_ports, db_ep.port);

    vec![production_db, production_web, test_ports, standard_ports]
}

/// XAMPP's own ports: Apache on 80 (and 443 with its SSL config), MariaDB on
/// 3306. The full upgrade promotes the new version's configs, which use these.
pub const STANDARD_APACHE_PORTS: &[u16] = &[80, 443];
pub const STANDARD_MARIADB_PORT: u16 = 3306;
/// What the full upgrade's test copy listens on.
const TEST_WEB_PORTS: &[u16] = &[8080, 8443];
const TEST_DB_PORT: u16 = 3307;

fn production_apache_ports(production_root: &Path) -> Vec<u16> {
    let mut ports: Vec<u16> =
        crate::production_endpoints::parse_apache_listen_endpoints(production_root)
            .iter()
            .map(|e| e.port)
            .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// Production's ports that aren't XAMPP's own, described for the operator.
/// Empty when production uses only the standard ports.
pub(crate) fn custom_production_ports(apache_ports: &[u16], db_port: u16) -> Vec<String> {
    let mut out: Vec<String> = apache_ports
        .iter()
        .filter(|p| !STANDARD_APACHE_PORTS.contains(p))
        .map(|p| format!("Apache on {p}"))
        .collect();
    if db_port != STANDARD_MARIADB_PORT {
        out.push(format!("MariaDB on {db_port}"));
    }
    out
}

/// The full upgrade doesn't carry custom ports (the pre-stop check refuses
/// them), so say so before an hour of preparation instead of after it.
fn standard_ports_check(apache_ports: &[u16], db_port: u16) -> PreflightCheck {
    let custom = custom_production_ports(apache_ports, db_port);
    if custom.is_empty() {
        return PreflightCheck::new(
            "standard_ports",
            "XAMPP's standard ports",
            CheckStatus::Pass,
            "Apache and MariaDB use XAMPP's standard ports, which the new version keeps",
        );
    }
    PreflightCheck::new(
        "standard_ports",
        "XAMPP's standard ports",
        CheckStatus::Fail,
        format!(
            "Your XAMPP uses {}. The full upgrade needs XAMPP's standard ports (Apache 80 and 443, \
             MariaDB 3306), because the new version's configs use them. Either set your XAMPP back \
             to those ports, or update PHP, MariaDB and phpMyAdmin one at a time from the start \
             screen: those updates keep your ports.",
            custom.join(" and ")
        ),
    )
}

/// The test copy's ports must be free, except where this tool's own leftover
/// test stack holds them. A port production itself uses is named as such:
/// stopping it would stop the user's own server. A port Windows has
/// reserved is named as such: there's no program to stop (pass 34 L1).
fn test_ports_check_with_holder(
    is_free: &dyn Fn(u16) -> bool,
    reserved: &dyn Fn(u16) -> Option<(u16, u16)>,
    holder: &dyn Fn(u16) -> Option<String>,
    ours: OurTestStack,
    production_apache_ports: &[u16],
    production_db_port: u16,
) -> PreflightCheck {
    let mut production_owned: Vec<String> = TEST_WEB_PORTS
        .iter()
        .filter(|p| production_apache_ports.contains(p))
        .map(|p| format!("your Apache uses {p}"))
        .collect();
    if production_db_port == TEST_DB_PORT {
        production_owned.push(format!("your MariaDB uses {TEST_DB_PORT}"));
    }
    if !production_owned.is_empty() {
        return PreflightCheck::new(
            "test_ports",
            "Ports for the test copy",
            CheckStatus::Fail,
            format!(
                "The test copy of the new version runs on 8080, 8443 and 3307, and {}. Don't stop \
                 your server for this: the full upgrade only supports XAMPP's standard ports (see \
                 the check below).",
                production_owned.join(" and ")
            ),
        );
    }
    // Before "ours": a reserved port can't be bound by our test stack either.
    let reserved_ports: Vec<(u16, (u16, u16))> = TEST_WEB_PORTS
        .iter()
        .chain(std::iter::once(&TEST_DB_PORT))
        .filter(|p| !is_free(**p))
        .filter_map(|p| reserved(*p).map(|range| (*p, range)))
        .collect();
    if !reserved_ports.is_empty() {
        return PreflightCheck::new(
            "test_ports",
            "Ports for the test copy",
            CheckStatus::Fail,
            format!(
                "The test copy of the new version runs on 8080, 8443 and 3307. {}.",
                crate::ports::reserved_ports_message(&reserved_ports)
            ),
        );
    }
    // Our test site listens on 8080 only, so it can't explain a busy 8443.
    let busy: Vec<String> = TEST_WEB_PORTS
        .iter()
        .filter(|p| !is_free(**p) && !(**p == 8080 && ours.web))
        .map(|p| {
            holder(*p).map_or_else(
                || format!("port {p} is in use by another program"),
                |h| crate::ports::port_in_use_message(*p, &h),
            )
        })
        .collect();
    let db_busy = !is_free(TEST_DB_PORT);
    if !busy.is_empty() {
        PreflightCheck::new(
            "test_ports",
            "Ports for the test copy",
            CheckStatus::Fail,
            format!(
                "{}. The test copy of the new version runs on 8080, 8443 and 3307.",
                busy.join("; ")
            ),
        )
    } else if db_busy && !ours.database {
        PreflightCheck::new(
            "test_ports",
            "Ports for the test copy",
            CheckStatus::Fail,
            holder(TEST_DB_PORT).map_or_else(|| "Port 3307 is in use by another program (not your XAMPP, and not this tool's test database). Stop that program and run the checks again.".into(), |h| crate::ports::port_in_use_message(TEST_DB_PORT, &h)),
        )
    } else if db_busy || !is_free(8080) {
        PreflightCheck::new(
            "test_ports",
            "Ports for the test copy",
            CheckStatus::Pass,
            "The test copy from an earlier run is still using some of its ports; it will be \
             stopped first.",
        )
    } else {
        PreflightCheck::new(
            "test_ports",
            "Ports for the test copy",
            CheckStatus::Pass,
            "8080, 8443 and 3307 are free",
        )
    }
}

#[cfg(test)]
fn test_ports_check(
    is_free: &dyn Fn(u16) -> bool,
    reserved: &dyn Fn(u16) -> Option<(u16, u16)>,
    ours: OurTestStack,
    apache: &[u16],
    db: u16,
) -> PreflightCheck {
    test_ports_check_with_holder(is_free, reserved, &|_| None, ours, apache, db)
}

#[cfg(test)]
fn port_checks(is_free: &dyn Fn(u16) -> bool, ours: OurTestStack) -> Vec<PreflightCheck> {
    let production_db = if is_free(3306) {
        PreflightCheck::new(
            "production_db",
            "Current database server",
            CheckStatus::Fail,
            "Nothing is answering on port 3306. Start MariaDB (for example from the XAMPP \
             Control Panel): the backup exports your databases from it.",
        )
    } else {
        PreflightCheck::new(
            "production_db",
            "Current database server",
            CheckStatus::Pass,
            "Port 3306 is in use, as expected while the current MariaDB is running",
        )
    };
    let production_web = if is_free(80) {
        PreflightCheck::new(
            "production_web",
            "Current web server",
            CheckStatus::Warn,
            "Nothing is answering on port 80. Preparation doesn't need Apache, but the sites \
             can't be checked before and after the upgrade unless it's running.",
        )
    } else {
        PreflightCheck::new(
            "production_web",
            "Current web server",
            CheckStatus::Pass,
            "Port 80 is in use, as expected while the current Apache is running",
        )
    };
    let test_ports = test_ports_check(is_free, &|_| None, ours, &[80, 443], STANDARD_MARIADB_PORT);
    vec![production_db, production_web, test_ports]
}

pub fn services_check(services: &[ServiceInfo], production_root: &Path) -> PreflightCheck {
    // The error names which service is missing (or ambiguous) and how to fix
    // it; a generic "none found" would hide that.
    match crate::services::resolve_services_from_list(services, production_root) {
        Ok((apache, mysql)) => PreflightCheck::new(
            "services",
            "Windows services",
            CheckStatus::Pass,
            format!("Found {apache}, {mysql}"),
        ),
        Err(e) => {
            let reason = match e {
                crate::error::MigrateError::GateBlocked(reason) => reason,
                other => other.to_string(),
            };
            PreflightCheck::new(
                "services",
                "Windows services",
                CheckStatus::Fail,
                format!("{reason}. Unrelated stock service names are never used."),
            )
        }
    }
}

pub fn admin_check(elevated: bool) -> PreflightCheck {
    PreflightCheck::new(
        "admin",
        "Administrator rights",
        CheckStatus::Pass,
        if elevated {
            "Running as administrator"
        } else {
            "Not needed to prepare. Windows will ask for administrator rights before the upgrade itself."
        },
    )
}

/// A warning, never a blocker: the upgrade replaces PHP anyway, but the new
/// XAMPP's PHP may still be behind (8.2.12 is the newest XAMPP release).
fn php_security_check(inputs: &AutopilotInputs) -> Option<PreflightCheck> {
    let version = crate::php_update::inventory::installed_php_version(&inputs.production_root)?;
    let note = crate::php_update::support::security_note(
        &version,
        &inputs.work_root,
        chrono::Local::now().date_naive(),
    )?;
    Some(PreflightCheck::new(
        "php_security",
        "PHP security fixes",
        CheckStatus::Warn,
        format!(
            "{note} Upgrading XAMPP doesn't fix this if the new XAMPP's PHP is also behind; \
             Update PHP only installs a fixed PHP."
        ),
    ))
}

/// The same warning for MariaDB: XAMPP 8.2.12, the newest release, still
/// ships MariaDB 10.4, which stopped getting security fixes in June 2024.
fn mariadb_security_check(inputs: &AutopilotInputs) -> Option<PreflightCheck> {
    let version = crate::mariadb_update::installed_version(&inputs.production_root)?;
    let note = crate::mariadb_update::support::support_note(
        &version,
        &inputs.work_root,
        chrono::Local::now().date_naive(),
    )?;
    Some(PreflightCheck::new(
        "mariadb_security",
        "MariaDB security fixes",
        CheckStatus::Warn,
        format!(
            "{note} Upgrading XAMPP doesn't fix this if the new XAMPP ships the same MariaDB line; \
             Update MariaDB only moves to a supported long-term release."
        ),
    ))
}

/// After a full upgrade: one sentence for each of the install's PHP and
/// MariaDB that is out of security support, behind its line's fixes, or
/// close to its end of life, naming the mode that fixes it. Empty when
/// both are fine or can't be read.
pub fn component_support_notes(
    root: &std::path::Path,
    work_root: &std::path::Path,
    today: chrono::NaiveDate,
) -> Vec<String> {
    let php = crate::php_update::inventory::installed_php_version(root)
        .and_then(|v| crate::php_update::support::security_note(&v, work_root, today))
        .map(|note| format!("{note} Use Update PHP only to install a fixed PHP."));
    let mariadb = crate::mariadb_update::installed_version(root)
        .and_then(|v| crate::mariadb_update::support::support_note(&v, work_root, today))
        .map(|note| {
            format!("{note} Use Update MariaDB only to move to a supported long-term release.")
        });
    let extras = crate::extra_components::detect_with(root, Some(work_root))
        .into_iter()
        .filter(|c| {
            matches!(
                c.status,
                crate::extra_components::ExtraStatus::EndOfLife
                    | crate::extra_components::ExtraStatus::Outdated
            )
        })
        .map(|c| {
            format!(
                "{} {} is out of date ({}). XAMPP Toolbox doesn't update it.",
                c.name,
                c.version.as_deref().unwrap_or("(version unknown)"),
                c.note
            )
        });
    php.into_iter().chain(mariadb).chain(extras).collect()
}

/// After a PHP-only update, the install's PHP can be newer than the XAMPP
/// being installed, which would quietly take PHP back (plan §5.8). XAMPP
/// releases are numbered after their PHP (XAMPP 8.2.12 ships PHP 8.2.12).
fn php_downgrade_check(inputs: &AutopilotInputs) -> Option<PreflightCheck> {
    let installed = crate::php_update::inventory::installed_php_version(&inputs.production_root)?;
    let incoming = crate::php_update::PhpVersion::parse(&inputs.staged_version)?;
    php_downgrade_message(&installed, &incoming).map(|message| {
        PreflightCheck::new(
            "php_downgrade",
            "PHP version after the upgrade",
            CheckStatus::Warn,
            message,
        )
    })
}

pub(crate) fn php_downgrade_message(
    installed: &crate::php_update::PhpVersion,
    incoming: &crate::php_update::PhpVersion,
) -> Option<String> {
    (incoming < installed && !incoming.same_release(installed)).then(|| {
        format!(
            "This install runs PHP {installed}, but XAMPP {incoming} brings PHP {incoming}, so PHP would go back to \
             an older version. Upgrade anyway and run Update PHP only again afterwards, or don't upgrade XAMPP."
        )
    })
}

/// After a Tomcat-only update, the install's Tomcat can be newer than the one
/// in the XAMPP being installed. A full upgrade would put Tomcat back.
fn tomcat_downgrade_check(inputs: &AutopilotInputs) -> Option<PreflightCheck> {
    let staged_root = crate::stage::staged_xampp_root(&inputs.work_root, &inputs.staged_version);
    let tomcat = inputs.production_root.join("tomcat");
    // Read-only check: a listing error just means no service sentence.
    let services: Vec<_> = crate::discover::list_services_via_sc()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| crate::services::service_runs_from(s, &tomcat))
        .collect();
    tomcat_downgrade_message(
        &inputs.production_root,
        &staged_root,
        &inputs.staged_version,
        &services,
    )
    .map(|message| {
        PreflightCheck::new(
            "tomcat_downgrade",
            "Tomcat version after the upgrade",
            CheckStatus::Warn,
            message,
        )
    })
}

/// `services` are the Windows services that run from the production Tomcat
/// folder; one naming an exe the staged Tomcat lacks won't start afterwards.
pub(crate) fn tomcat_downgrade_message(
    production_root: &Path,
    staged_root: &Path,
    xampp_version: &str,
    services: &[crate::discover::ServiceInfo],
) -> Option<String> {
    use crate::component_version::ComponentVersion;
    let installed = crate::extra_components::tomcat_version(&production_root.join("tomcat"))?;
    let staged = crate::extra_components::tomcat_version(&staged_root.join("tomcat"))?;
    (ComponentVersion::parse_release(&staged)? < ComponentVersion::parse_release(&installed)?)
        .then(|| {
            let mut message = format!(
                "This install runs Tomcat {installed}, but XAMPP {xampp_version} brings Tomcat {staged}, so Tomcat would \
                 go back to an older version. Upgrade anyway and run Components, then Update Tomcat again afterwards, or \
                 don't upgrade XAMPP."
            );
            for service in services {
                let Some(exe) = crate::services::service_executable_lenient(&service.image_path)
                else {
                    continue;
                };
                let Some(file) = exe.file_name() else { continue };
                if !staged_root.join("tomcat").join("bin").join(file).is_file() {
                    message.push_str(&format!(
                        " The Tomcat service {} runs bin\\{}, which XAMPP {xampp_version} doesn't have, so the service \
                         won't start after the upgrade until you update Tomcat again (Components, then Update Tomcat). \
                         Web apps written for Tomcat 10 or newer (jakarta) won't run on Tomcat {staged}.",
                        service.name,
                        file.to_string_lossy()
                    ));
                    break;
                }
            }
            message
        })
}

fn audit_check(inputs: &AutopilotInputs, secrets: &Secrets) -> PreflightCheck {
    let password = secrets
        .db_password
        .clone()
        .or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok());
    let report = match crate::audit::run_audit_with_password(
        Some(&inputs.production_root),
        &inputs.work_root,
        password.as_deref(),
    ) {
        Ok(r) => r,
        Err(e) => {
            return PreflightCheck::new(
                "audit",
                "Audit of the current install",
                CheckStatus::Fail,
                e.to_string(),
            )
        }
    };
    let databases = report.install.detected_databases.len();
    if report.workflow.blockers.is_empty() {
        PreflightCheck::new(
            "audit",
            "Audit of the current install",
            CheckStatus::Pass,
            format!(
                "No blockers; {} found",
                crate::plural(databases as usize, "database")
            ),
        )
    } else {
        PreflightCheck::new(
            "audit",
            "Audit of the current install",
            CheckStatus::Fail,
            format!("Blockers: {}", report.workflow.blockers.join("; ")),
        )
    }
}

/// Space needed on the work folder's drive: the backup (files + SQL,
/// with the datadir as a proxy for dump size), the staged tree, the
/// promotion preview (new tree + the current files it carries), the cold
/// DB snapshot, and the test database. On the XAMPP drive: the new tree
/// promoted beside the renamed old one (the rename itself is free).
pub fn disk_checks(
    free_work: Option<u64>,
    free_production: Option<u64>,
    same_drive: bool,
    files: u64,
    datadir: u64,
    staged_tree_bytes: u64,
) -> Vec<PreflightCheck> {
    let with_margin = |b: u64| b + b * DISK_MARGIN_PERCENT / 100;
    let work_need = 2 * files + 3 * datadir + 2 * staged_tree_bytes;
    let production_need = files + datadir + staged_tree_bytes;

    let one = |id: &str, title: &str, free: Option<u64>, need: u64| {
        let need = with_margin(need);
        match free {
            None => PreflightCheck::new(
                id,
                title,
                CheckStatus::Warn,
                format!(
                    "Couldn't read the free space. About {} is needed.",
                    gib(need)
                ),
            ),
            Some(f) if f < need => PreflightCheck::new(
                id,
                title,
                CheckStatus::Fail,
                format!(
                    "{} free, about {} needed. Free up space or choose another drive.",
                    gib(f),
                    gib(need)
                ),
            ),
            Some(f) => PreflightCheck::new(
                id,
                title,
                CheckStatus::Pass,
                format!("{} free, about {} needed", gib(f), gib(need)),
            ),
        }
    };

    if same_drive {
        vec![one(
            "disk",
            "Disk space",
            free_work,
            work_need + production_need,
        )]
    } else {
        vec![
            one(
                "disk",
                "Disk space for the work folder",
                free_work,
                work_need,
            ),
            one(
                "disk_production",
                "Disk space on the XAMPP drive",
                free_production,
                production_need,
            ),
        ]
    }
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GIB as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_install_that_finalize_could_not_delete_is_reported() {
        let base = std::env::temp_dir().join(format!(
            "xampp-leftover-install-{:016x}",
            rand::random::<u64>()
        ));
        let rollback = base.join("xampp-original");
        std::fs::create_dir_all(&rollback).unwrap();
        assert!(leftover_old_install_check(&rollback).is_none());
        let doomed = base.join(format!(
            "{}xampp-original-00ff00ff00ff00ff",
            crate::component_swap::DELETING_PREFIX
        ));
        std::fs::create_dir_all(&doomed).unwrap();
        let check = leftover_old_install_check(&rollback).unwrap();
        assert_eq!(check.status, CheckStatus::Warn);
        assert!(
            check.detail.contains("xampp-original-00ff00ff00ff00ff"),
            "{}",
            check.detail
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_newer_installed_tomcat_than_the_staged_xampps_is_warned_about() {
        let base = std::env::temp_dir().join(format!(
            "xampp-tomcat-downgrade-{:016x}",
            rand::random::<u64>()
        ));
        let notes = |root: &Path, version: &str| {
            std::fs::create_dir_all(root.join("tomcat")).unwrap();
            std::fs::write(
                root.join("tomcat").join("RELEASE-NOTES"),
                format!(
                    "Apache Tomcat Version {version}
"
                ),
            )
            .unwrap();
        };
        let (installed, staged) = (base.join("installed"), base.join("staged"));
        notes(&installed, "9.0.124");
        notes(&staged, "8.5.96");
        let message = tomcat_downgrade_message(&installed, &staged, "8.2.12", &[]).unwrap();
        assert!(
            message.contains("runs Tomcat 9.0.124")
                && message.contains("XAMPP 8.2.12 brings Tomcat 8.5.96")
                && message.contains("Update Tomcat again")
                && !message.contains("service"),
            "{message}"
        );
        // A service on a Tomcat exe the staged folder lacks gets a plain warning.
        let svc = crate::discover::ServiceInfo {
            name: "Tomcat".into(),
            state: "RUNNING".into(),
            image_path: format!(
                "\"{}\" //RS//Tomcat",
                installed
                    .join("tomcat")
                    .join("bin")
                    .join("tomcat10.exe")
                    .display()
            ),
        };
        std::fs::create_dir_all(staged.join("tomcat").join("bin")).unwrap();
        std::fs::write(staged.join("tomcat").join("bin").join("tomcat8.exe"), "").unwrap();
        let with = tomcat_downgrade_message(&installed, &staged, "8.2.12", &[svc]).unwrap();
        assert!(
            with.contains(
                "The Tomcat service Tomcat runs bin\\tomcat10.exe, which XAMPP 8.2.12 doesn't have"
            ) && with.contains("jakarta"),
            "{with}"
        );
        // Same or newer in the package, or no Tomcat on either side: nothing to say.
        assert!(tomcat_downgrade_message(&staged, &installed, "9.0.124", &[]).is_none());
        assert!(tomcat_downgrade_message(&installed, &installed, "9.0.124", &[]).is_none());
        assert!(tomcat_downgrade_message(&installed, &base.join("none"), "8.2.12", &[]).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn copies_kept_by_earlier_component_updates_block_the_upgrade() {
        let root = std::env::temp_dir().join(format!(
            "xampp-retained-copies-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("mysql")).unwrap();
        std::fs::create_dir_all(root.join("php-incoming-8.2.1")).unwrap();
        assert!(retained_component_copies_check(&root).is_none());
        std::fs::create_dir_all(root.join("mysql-previous-10.4.32-ab12")).unwrap();
        std::fs::create_dir_all(root.join("phpMyAdmin-failed-5.2.2-cd34")).unwrap();
        let check = retained_component_copies_check(&root).unwrap();
        assert_eq!(check.status, CheckStatus::Fail);
        assert!(
            check.detail.contains("mysql-previous-10.4.32-ab12"),
            "{}",
            check.detail
        );
        assert!(
            check.detail.contains("phpMyAdmin-failed-5.2.2-cd34"),
            "{}",
            check.detail
        );
        assert!(!check.detail.contains("php-incoming"), "{}", check.detail);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn status_of(checks: &[PreflightCheck], id: &str) -> CheckStatus {
        checks.iter().find(|c| c.id == id).unwrap().status
    }

    #[test]
    fn warns_when_the_new_xampp_would_take_php_back() {
        let v = |s| crate::php_update::PhpVersion::parse(s).unwrap();
        let message = php_downgrade_message(&v("8.2.35"), &v("8.2.12")).unwrap();
        assert!(message.contains("PHP 8.2.35"), "{message}");
        assert!(php_downgrade_message(&v("8.4.27"), &v("8.2.12")).is_some());
        assert!(php_downgrade_message(&v("8.2.12"), &v("8.2.12")).is_none());
        assert!(php_downgrade_message(&v("8.2.12"), &v("8.3.0")).is_none());
    }

    #[test]
    fn ports_pass_when_production_runs_and_test_ports_are_free() {
        let checks = port_checks(&|p| ![80, 3306].contains(&p), OurTestStack::default());
        assert!(
            checks.iter().all(|c| c.status == CheckStatus::Pass),
            "{checks:?}"
        );
    }

    #[test]
    fn stopped_production_database_blocks() {
        let checks = port_checks(&|p| p != 80, OurTestStack::default());
        assert_eq!(status_of(&checks, "production_db"), CheckStatus::Fail);
    }

    #[test]
    fn stopped_production_web_server_only_warns() {
        let checks = port_checks(&|p| p != 3306, OurTestStack::default());
        assert_eq!(status_of(&checks, "production_web"), CheckStatus::Warn);
    }

    #[test]
    fn busy_test_web_port_blocks_and_names_the_port() {
        let checks = port_checks(&|p| ![80, 3306, 8443].contains(&p), OurTestStack::default());
        let c = checks.iter().find(|c| c.id == "test_ports").unwrap();
        assert_eq!(c.status, CheckStatus::Fail);
        assert!(c.detail.contains("8443"), "{}", c.detail);
    }

    #[test]
    fn port_3307_is_fine_only_when_it_is_our_own_test_database() {
        let busy = |p: u16| ![80, 3306, 3307].contains(&p);
        let db = OurTestStack {
            database: true,
            web: false,
        };
        assert_eq!(
            status_of(&port_checks(&busy, db), "test_ports"),
            CheckStatus::Pass
        );
        assert_eq!(
            status_of(&port_checks(&busy, OurTestStack::default()), "test_ports"),
            CheckStatus::Fail
        );
    }

    #[test]
    fn port_8080_is_fine_only_when_it_is_our_own_test_site() {
        let busy = |p: u16| ![80, 3306, 8080].contains(&p);
        let web = OurTestStack {
            database: false,
            web: true,
        };
        assert_eq!(
            status_of(&port_checks(&busy, web), "test_ports"),
            CheckStatus::Pass
        );
        assert_eq!(
            status_of(&port_checks(&busy, OurTestStack::default()), "test_ports"),
            CheckStatus::Fail
        );
        // Our site doesn't use 8443, so a busy 8443 still blocks.
        let both = |p: u16| ![80, 3306, 8080, 8443].contains(&p);
        assert_eq!(
            status_of(&port_checks(&both, web), "test_ports"),
            CheckStatus::Fail
        );
    }

    #[test]
    fn production_mariadb_on_3307_is_named_not_reported_as_a_stranger() {
        // Production MariaDB on 3307 and Apache on 80: both busy.
        let busy = |p: u16| ![80, 3307].contains(&p);
        let c = test_ports_check(&busy, &|_| None, OurTestStack::default(), &[80, 443], 3307);
        assert_eq!(c.status, CheckStatus::Fail);
        assert!(c.detail.contains("your MariaDB uses 3307"), "{}", c.detail);
        assert!(!c.detail.contains("Stop it"), "{}", c.detail);
        assert!(c.detail.contains("Don't stop"), "{}", c.detail);
    }

    /// Pass 34 L1: a test port inside a Windows-reserved range is named as
    /// reserved, with advice that works, not "stop that program".
    #[test]
    fn a_reserved_test_port_is_named_as_reserved_not_as_another_program() {
        let busy = |p: u16| ![80, 3306, 8080].contains(&p);
        let reserved = |p: u16| (8040..=8139).contains(&p).then_some((8040, 8139));
        // Even with our own test site recorded: it can't hold a reserved port.
        let web = OurTestStack {
            database: false,
            web: true,
        };
        let c = test_ports_check(&busy, &reserved, web, &[80, 443], 3306);
        assert_eq!(c.status, CheckStatus::Fail);
        assert!(
            c.detail.contains("8080 (in its reserved ports 8040-8139)"),
            "{}",
            c.detail
        );
        assert!(c.detail.contains("net stop winnat"), "{}", c.detail);
        assert!(!c.detail.contains("another program"), "{}", c.detail);
        // A busy port outside any reserved range keeps the old message.
        let busy_8443 = |p: u16| ![80, 3306, 8443].contains(&p);
        let c = test_ports_check(
            &busy_8443,
            &reserved,
            OurTestStack::default(),
            &[80, 443],
            3306,
        );
        assert!(c.detail.contains("another program"), "{}", c.detail);
    }

    #[test]
    fn test_port_conflict_names_listener_but_preserves_our_stack_exemption() {
        let free = |p: u16| p != 8080;
        let holder = |p: u16| (p == 8080).then(|| "PID 123 (node.exe)".to_string());
        let check = test_ports_check_with_holder(
            &free,
            &|_| None,
            &holder,
            OurTestStack::default(),
            &[80, 443],
            3306,
        );
        assert_eq!(check.status, CheckStatus::Fail);
        assert!(
            check.detail.contains("PID 123 (node.exe)"),
            "{}",
            check.detail
        );
        let ours = OurTestStack {
            web: true,
            database: false,
        };
        let check = test_ports_check_with_holder(&free, &|_| None, &holder, ours, &[80, 443], 3306);
        assert_eq!(check.status, CheckStatus::Pass);
    }

    #[test]
    fn production_apache_on_8080_is_named_not_reported_as_a_stranger() {
        let busy = |p: u16| ![8080, 3306].contains(&p);
        let c = test_ports_check(&busy, &|_| None, OurTestStack::default(), &[8080], 3306);
        assert_eq!(c.status, CheckStatus::Fail);
        assert!(c.detail.contains("your Apache uses 8080"), "{}", c.detail);
        assert!(!c.detail.contains("stop that program"), "{}", c.detail);
    }

    #[test]
    fn custom_production_ports_block_preflight_and_name_the_ports() {
        let pass = standard_ports_check(&[80, 443], 3306);
        assert_eq!(pass.status, CheckStatus::Pass);
        // SSL turned off is still standard.
        assert_eq!(standard_ports_check(&[80], 3306).status, CheckStatus::Pass);
        let c = standard_ports_check(&[443, 8080], 3307);
        assert_eq!(c.status, CheckStatus::Fail);
        assert!(
            c.detail.contains("Apache on 8080") && c.detail.contains("MariaDB on 3307"),
            "{}",
            c.detail
        );
        assert!(!c.detail.contains("Apache on 443"), "{}", c.detail);
        assert_eq!(
            status_of(&[standard_ports_check(&[81], 3306)], "standard_ports"),
            CheckStatus::Fail
        );
    }

    #[test]
    fn custom_ports_in_a_production_folder_are_read_from_its_configs() {
        let root = std::env::temp_dir().join(format!(
            "xampp-preflight-ports-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("apache/conf")).unwrap();
        std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 8080\n").unwrap();
        std::fs::write(root.join("mysql/bin/my.ini"), "[mysqld]\nport=3307\n").unwrap();
        let apache = production_apache_ports(&root);
        let db = crate::production_endpoints::parse_mariadb_endpoint(&root).port;
        assert_eq!(apache, vec![8080]);
        assert_eq!(db, 3307);
        assert_eq!(standard_ports_check(&apache, db).status, CheckStatus::Fail);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn services_are_matched_by_image_path_under_the_production_root() {
        let svc = |name: &str, path: &str| ServiceInfo {
            name: name.into(),
            state: "RUNNING".into(),
            image_path: path.into(),
        };
        let services = [
            svc(
                "Apache2.4",
                r#""D:\xampp\apache\bin\httpd.exe" -k runservice"#,
            ),
            svc(
                "mysql",
                r"D:\xampp\mysql\bin\mysqld.exe --defaults-file=...",
            ),
            svc("Other", r"C:\elsewhere\thing.exe"),
        ];
        let c = services_check(&services, Path::new(r"D:\xampp"));
        assert_eq!(c.status, CheckStatus::Pass);
        assert_eq!(c.detail, "Found Apache2.4, mysql");
        assert_eq!(
            services_check(&services, Path::new(r"E:\xampp")).status,
            CheckStatus::Fail
        );
        // Only Apache registered: MySQL is named, with the Control Panel fix.
        let half = services_check(&services[..1], Path::new(r"D:\xampp"));
        assert_eq!(half.status, CheckStatus::Fail);
        assert!(
            half.detail.starts_with("MySQL isn't installed"),
            "{}",
            half.detail
        );
        assert!(half.detail.contains("Service column"), "{}", half.detail);
        assert!(
            !half.detail.contains("No Windows services"),
            "{}",
            half.detail
        );
    }

    #[test]
    fn admin_rights_never_block_preparation() {
        assert_eq!(admin_check(false).status, CheckStatus::Pass);
    }

    #[test]
    fn disk_space_on_one_drive_adds_both_needs_plus_margin() {
        // files 10 GiB, datadir 2 GiB: work 20+6+2 = 28, production 10+2+1 = 13,
        // total 41 GiB, plus 20% = 49.2 GiB.
        let checks = disk_checks(Some(49 * GIB), None, true, 10 * GIB, 2 * GIB, GIB);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].status, CheckStatus::Fail);
        assert!(
            checks[0].detail.contains("49.2 GB needed"),
            "{}",
            checks[0].detail
        );
        let checks = disk_checks(Some(50 * GIB), None, true, 10 * GIB, 2 * GIB, GIB);
        assert_eq!(checks[0].status, CheckStatus::Pass);
    }

    #[test]
    fn disk_space_on_two_drives_is_checked_per_drive() {
        let checks = disk_checks(Some(100 * GIB), Some(GIB), false, 10 * GIB, 2 * GIB, GIB);
        assert_eq!(status_of(&checks, "disk"), CheckStatus::Pass);
        assert_eq!(status_of(&checks, "disk_production"), CheckStatus::Fail);
    }

    #[test]
    fn unknown_free_space_warns_instead_of_passing() {
        let checks = disk_checks(None, None, true, GIB, GIB, GIB);
        assert_eq!(checks[0].status, CheckStatus::Warn);
    }

    #[test]
    fn invalid_folders_stop_the_checks_with_one_failure() {
        let missing = std::env::temp_dir().join("xampp-toolbox-preflight-no-such-xampp");
        let inputs = AutopilotInputs {
            work_root: std::env::temp_dir().join("xampp-toolbox-preflight-work"),
            production_root: missing,
            rollback_root: std::env::temp_dir().join("xampp-toolbox-preflight-rollback"),
            staged_version: "8.2.12".into(),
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
            carry_mailpit_messages: false,
        };
        let report = run_preflight(&inputs, &Secrets::default()).unwrap();
        assert_eq!(report.checks.len(), 1);
        assert!(report.blocked());
    }
}

#[cfg(test)]
mod support_note_tests {
    #[test]
    fn an_install_without_readable_php_or_mariadb_gets_no_support_notes() {
        let root = std::env::temp_dir().join(format!(
            "xampp-support-notes-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("php")).unwrap();
        std::fs::create_dir_all(root.join("mysql").join("bin")).unwrap();
        let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
        assert!(super::component_support_notes(&root, &root, today).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_out_of_date_tomcat_gets_a_support_note() {
        let root = std::env::temp_dir().join(format!(
            "xampp-support-notes-extra-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("tomcat")).unwrap();
        std::fs::write(
            root.join("tomcat").join("RELEASE-NOTES"),
            "Apache Tomcat Version 8.5.96\n",
        )
        .unwrap();
        let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
        let notes = super::component_support_notes(&root, &root, today);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("Apache Tomcat 8.5.96 is out of date"));
        assert!(notes[0].ends_with("XAMPP Toolbox doesn't update it."));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn mdb(s: &str) -> crate::mariadb_update::MariaDbVersion {
        crate::mariadb_update::MariaDbVersion::parse_release(s).unwrap()
    }

    /// The incident: 10.4.32 installed, the package has 10.4.28. Known
    /// before the backup, so it fails here.
    #[test]
    fn an_older_mariadb_in_the_package_fails_before_the_backup() {
        let (status, message) =
            super::downgrade_check_from(Some(&mdb("10.4.32")), Ok(mdb("10.4.28"))).unwrap();
        assert_eq!(status, super::CheckStatus::Fail);
        assert!(
            message.contains("10.4.32") && message.contains("10.4.28"),
            "{message}"
        );
        assert!(super::downgrade_check_from(Some(&mdb("10.4.28")), Ok(mdb("10.4.32"))).is_none());
        assert!(super::downgrade_check_from(Some(&mdb("10.4.32")), Ok(mdb("10.4.32"))).is_none());
    }

    #[test]
    fn the_standing_blocker_names_both_versions_and_where_to_go() {
        let message = super::standing_downgrade_message(&mdb("10.4.32"), &mdb("10.4.28"));
        assert_eq!(
            message,
            "The full upgrade can't run on this install: your MariaDB 10.4.32 is newer than the \
             10.4.28 in this XAMPP package. Use 'Update part of XAMPP' instead."
        );
    }

    #[test]
    fn a_version_that_cant_be_read_warns_instead_of_passing() {
        let (status, message) = super::downgrade_check_from(
            Some(&mdb("10.4.32")),
            Err("the XAMPP package isn't downloaded yet".into()),
        )
        .unwrap();
        assert_eq!(status, super::CheckStatus::Warn);
        assert!(
            message.contains("isn't downloaded yet") && message.contains("checked again"),
            "{message}"
        );
        let (status, _) = super::downgrade_check_from(None, Ok(mdb("10.4.28"))).unwrap();
        assert_eq!(status, super::CheckStatus::Warn);
    }

    #[test]
    fn a_missing_or_unpinned_package_is_never_run_and_says_why() {
        let work =
            std::env::temp_dir().join(format!("xampp-bundled-mdb-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&work).unwrap();
        let missing = crate::stage::bundled_mariadb_version(&work, "8.2.12", None).unwrap_err();
        assert!(missing.contains("isn't downloaded yet"), "{missing}");
        let unpinned = crate::stage::bundled_mariadb_version(&work, "0.0.1", None).unwrap_err();
        assert!(unpinned.contains("isn't a pinned release"), "{unpinned}");
        // A file that isn't the pinned package: refused by hash, nothing extracted.
        let fake = work.join("fake.zip");
        std::fs::write(&fake, b"PK\x03\x04 not the package").unwrap();
        let tampered =
            crate::stage::bundled_mariadb_version(&work, "8.2.12", Some(&fake)).unwrap_err();
        assert!(
            tampered.contains("doesn't match the pinned SHA-256"),
            "{tampered}"
        );
        let leftovers = std::fs::read_dir(&work)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".bundled-mariadb-")
            })
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&work);
    }
}

#[cfg(test)]
mod extra_components_tests {
    use super::*;
    use crate::extra_components::{ExtraComponent, ExtraStatus, RunningExtra};

    fn comp(
        id: &'static str,
        name: &'static str,
        version: &str,
        status: ExtraStatus,
        note: &str,
    ) -> ExtraComponent {
        ExtraComponent {
            id,
            name,
            folder: "x",
            version: Some(version.into()),
            status,
            note: note.into(),
        }
    }

    #[test]
    fn nothing_detected_means_no_check() {
        let root =
            std::env::temp_dir().join(format!("xampp-extra-none-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let inputs = AutopilotInputs {
            work_root: root.clone(),
            production_root: root.clone(),
            rollback_root: root.clone(),
            staged_version: "8.2.12".into(),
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
            carry_mailpit_messages: false,
        };
        assert!(extra_components_check(&inputs).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_interrupted_tomcat_update_warns_with_the_recovery_sentence() {
        let base =
            std::env::temp_dir().join(format!("xampp-extra-int-{:016x}", rand::random::<u64>()));
        let (root, work) = (base.join("xampp"), base.join("work"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let now = chrono::Utc::now();
        let journal = serde_json::json!({
            "xampp_root": root, "mode": "service", "from_version": "9.0.100",
            "to_version": "9.0.124", "from_major": 9, "to_major": 9,
            "line_change": false, "javax_conversion": false, "was_running": false,
            "previous_dir": root.join("tomcat-previous-9.0.100"),
            "incoming_dir": root.join("tomcat-incoming-9.0.124"),
            "auto_rollback": true, "step": "old_moved_aside",
            "started_at": now, "updated_at": now,
        });
        std::fs::write(
            work.join(crate::tomcat_update::switch::JOURNAL_FILE),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        let inputs = AutopilotInputs {
            work_root: work.clone(),
            production_root: root.clone(),
            rollback_root: root.clone(),
            staged_version: "8.2.12".into(),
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
            carry_mailpit_messages: false,
        };
        let check = extra_components_check(&inputs).unwrap();
        assert_eq!(check.status, CheckStatus::Warn);
        assert!(check.detail.contains(
            "An update to Tomcat 9.0.124 didn't finish; open Components, then Update Tomcat to recover it."
        ));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_end_of_life_tomcat_warns_with_its_note() {
        let tomcat = comp(
            "tomcat",
            "Apache Tomcat",
            "8.5.96",
            ExtraStatus::EndOfLife,
            "Tomcat 8.5 reached end of life on 31 March 2024 and gets no security fixes.",
        );
        let (status, detail) = extra_components_detail(&[tomcat], None, &[]);
        assert_eq!(status, CheckStatus::Warn);
        assert!(detail.contains("Apache Tomcat 8.5.96: Tomcat 8.5 reached end of life"));
        assert!(detail.ends_with("XAMPP Toolbox doesn't update these; it only reports them."));
    }

    #[test]
    fn a_running_filezilla_warns_and_names_its_service() {
        let fz = comp(
            "filezilla",
            "FileZilla Server",
            "1.12.6",
            ExtraStatus::Current,
            "ok.",
        );
        let running = [RunningExtra {
            id: "filezilla",
            services: vec!["FileZilla Server".into()],
            processes: vec![],
        }];
        let (status, detail) = extra_components_detail(&[fz], None, &running);
        assert_eq!(status, CheckStatus::Warn);
        assert!(detail.contains(
            "FileZilla Server is set up as a Windows service (FileZilla Server). Close it"
        ));
        assert!(!detail.contains("no process found"));
        for (processes, services, expected) in [
            (vec!["FileZilla server.exe"], vec![], "FileZilla Server is running (FileZilla server.exe). Close it"),
            (vec!["FileZilla server.exe"], vec!["FileZilla Server"], "is running (FileZilla server.exe) and set up as a Windows service (FileZilla Server). Close it"),
        ] {
            let running = [RunningExtra {
                id: "filezilla",
                services: services.into_iter().map(String::from).collect(),
                processes: processes.into_iter().map(String::from).collect(),
            }];
            let fz = comp("filezilla", "FileZilla Server", "1.12.6", ExtraStatus::Current, "ok.");
            let (_, detail) = extra_components_detail(&[fz], None, &running);
            assert!(detail.contains(expected), "{detail}");
        }
    }

    #[test]
    fn all_current_and_idle_passes_and_staged_versions_are_reported() {
        let fz = comp(
            "filezilla",
            "FileZilla Server",
            "1.12.6",
            ExtraStatus::Current,
            "ok.",
        );
        let mercury = comp(
            "mercury",
            "Mercury mail server",
            "4.91",
            ExtraStatus::Current,
            "ok.",
        );
        let staged = [comp(
            "filezilla",
            "FileZilla Server",
            "0.9.41",
            ExtraStatus::EndOfLife,
            "old.",
        )];
        let (status, detail) =
            extra_components_detail(&[fz, mercury], Some(("8.2.12", &staged)), &[]);
        assert_eq!(status, CheckStatus::Pass);
        assert!(detail.contains("After the upgrade it will be 0.9.41 (from XAMPP 8.2.12)."));
        assert!(detail.contains(
            "XAMPP 8.2.12 doesn't include it, so its folder is left in the rollback folder."
        ));
    }
}
