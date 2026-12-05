//! Explicitly approved storage grants and backed-up, offline mysql.db repair.
//! No user SQL is accepted. Passwords are used only by a fixed stdin PHP protocol.
use super::{config::Config, prepare, storage, switch};
use crate::{file_inventory::FileInventory, MigrateError, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

fn blocked(s: &str) -> MigrateError {
    MigrateError::GateBlocked(s.into())
}
pub const JOURNAL: &str = "phpmyadmin-storage-repair.json";

pub fn ensure_no_pending(work: &Path) -> Result<()> {
    let path = super::artifact::work_path(work, JOURNAL)?;
    if path.exists() {
        let journal: Journal = serde_json::from_slice(&std::fs::read(path)?)
            .map_err(|_| blocked("storage repair journal is unreadable; preserve the backup and recover storage first"))?;
        if journal.schema_version != 1 || !journal.step.is_closed() {
            return Err(blocked(
                "resume the pending phpMyAdmin storage repair before starting an upgrade",
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Planned,
    Stopping,
    Stopped,
    BackedUp,
    Repairing,
    Repaired,
    Starting,
    Complete,
    /// Closed without repairing: the database was put back as it was before
    /// the repair (or was found running) by `recover_stopped`.
    Abandoned,
}

impl Step {
    pub fn is_closed(self) -> bool {
        matches!(self, Step::Complete | Step::Abandoned)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    schema_version: u32,
    pub xampp_root: PathBuf,
    pub version: String,
    pub step: Step,
    pub backup_dir: PathBuf,
    inventory: Option<FileInventory>,
    runtime_binding: String,
    /// Persist before startup so a resumed start never repeats offline work
    /// or turns a clean offline check into a claimed successful repair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offline_outcome: Option<OfflineOutcome>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum OfflineOutcome {
    Repaired,
    NoDamage,
}

#[derive(Serialize)]
pub struct RepairReport {
    pub storage_passed: bool,
    pub permissions_granted: bool,
    pub needs_privilege_repair: bool,
    pub backup_dir: Option<PathBuf>,
    pub storage: Option<storage::StorageReport>,
    pub message: String,
}

#[derive(Serialize)]
pub struct RecoveryStatus {
    pub version: String,
    pub step: Step,
    pub backup_dir: PathBuf,
}

#[derive(Serialize)]
pub struct PlanPreview {
    pub control_user: String,
    pub database: String,
    pub host: String,
    pub port: u16,
}

pub fn preview(root: &Path, work: &Path, version: &str) -> Result<PlanPreview> {
    crate::safety_io::separate(root, work)?;
    let _root = crate::safety_io::operation_lock(root)?;
    let _work = crate::safety_io::operation_lock(work)?;
    let (marker, _) = prepare::verified_preparation(root, work, version)?;
    if !marker.validation_eligible {
        return Err(blocked(
            "resolve preparation blockers before repairing storage",
        ));
    }
    let config = Config::parse(&std::fs::read_to_string(
        marker.prepared_dir.join("config.inc.php"),
    )?)
    .map_err(|_| blocked("storage repair configuration could not be inspected"))?;
    let (host, port) = storage::local_connection(root, &config)?;
    Ok(PlanPreview {
        control_user: storage::text_value(&config, "controluser", "")?.into(),
        database: storage::text_value(&config, "pmadb", "")?.into(),
        host,
        port,
    })
}

pub fn recovery_status(root: &Path, work: &Path) -> Result<Option<RecoveryStatus>> {
    Ok(status(root, work)?.map(|j| RecoveryStatus {
        version: j.version,
        step: j.step,
        backup_dir: j.backup_dir,
    }))
}

/// Launch discovery must follow the repair's recorded install, even if the
/// user cleared or changed the XAMPP setting after the failure.
pub fn recovery_status_in(work: &Path) -> Result<Option<RecoveryStatus>> {
    let path = super::artifact::work_path(work, JOURNAL)?;
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let journal: Journal = serde_json::from_slice(&raw)
        .map_err(|_| blocked("storage repair journal is unreadable; MariaDB may be stopped. Preserve the journal and database backup"))?;
    recovery_status(&journal.xampp_root, work)
}

// The request never implements Debug and is never written to a report.
#[derive(Serialize)]
pub(crate) struct Request<'a> {
    pub action: &'a str,
    pub host: &'a str,
    pub port: u16,
    pub data_dir: String,
    pub root_password: &'a str,
    pub control_user: &'a str,
    pub control_password: &'a str,
    pub database: &'a str,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reply {
    pub state: String,
    pub error_code: Option<u32>,
}

pub(crate) fn run(root: &Path, work: &Path, request: &Request<'_>) -> Result<Reply> {
    let path = super::artifact::work_path(
        work,
        &format!(
            "phpmyadmin-probes/repair-{:016x}.php",
            rand::random::<u64>()
        ),
    )?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let guard = Cleanup(path);
    use std::io::Write;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&guard.0)?
        .write_all(include_bytes!("storage_repair.php"))?;
    let input = serde_json::to_vec(request)?;
    if input.len() > 65536 {
        return Err(blocked(
            "storage repair credentials exceed the private input limit",
        ));
    }
    let mut command = crate::platform::command(root.join("php/php.exe"));
    command
        .arg("-n")
        .arg("-d")
        .arg(format!("extension_dir={}", root.join("php/ext").display()))
        .args([
            "-d",
            "extension=mysqli",
            "-d",
            "display_errors=0",
            "-d",
            "log_errors=0",
            "-f",
        ])
        .arg(&guard.0)
        .env("PHP_INI_SCAN_DIR", "")
        .env_remove("MYSQL_PWD")
        .env_remove("XAMPP_TOOLBOX_DB_PASSWORD")
        .current_dir(guard.0.parent().unwrap());
    let bytes = storage::run_bounded(&mut command, input, Duration::from_secs(60))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| blocked("the storage repair returned invalid private evidence"))
}

pub fn status(root: &Path, work: &Path) -> Result<Option<Journal>> {
    let path = super::artifact::work_path(work, JOURNAL)?;
    if !path.exists() {
        return Ok(None);
    }
    let journal: Journal = serde_json::from_slice(&std::fs::read(path)?).map_err(|_| {
        blocked("storage repair journal is unreadable; preserve it and the database backup")
    })?;
    // Normalized: the app and the CLI may spell the same folder differently.
    if journal.schema_version != 1
        || crate::safety_io::normalized(&journal.xampp_root)? != crate::safety_io::normalized(root)?
    {
        return Err(blocked(
            "the storage repair belongs to a different installation or schema",
        ));
    }
    let parent = super::artifact::work_path(work, "phpmyadmin-storage-backups")?;
    if journal
        .backup_dir
        .parent()
        .map(crate::safety_io::normalized)
        .transpose()?
        != Some(crate::safety_io::normalized(&parent)?)
        || !journal
            .backup_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(blocked("the storage repair backup path is invalid"));
    }
    if !journal.step.is_closed() && journal.step >= Step::BackedUp && journal.inventory.is_none() {
        return Err(blocked(
            "the storage repair has no verified backup inventory",
        ));
    }
    Ok(Some(journal))
}

pub struct Options<'a> {
    pub root: &'a Path,
    pub work: &'a Path,
    pub version: &'a str,
    pub typed_path: &'a str,
    pub approved: bool,
    pub allow_offline_repair: bool,
    pub password: &'a str,
}

fn pending_for_repair(root: &Path, work: &Path, version: &str) -> Result<Option<Journal>> {
    let pending = status(root, work)?.filter(|j| !j.step.is_closed());
    if let Some(journal) = &pending {
        if journal.version != version {
            return Err(blocked(
                "resume storage repair for its recorded release before preparing another version",
            ));
        }
    } else {
        crate::component_swap::ensure_no_full_upgrade_open_for(
            work,
            "repairing phpMyAdmin storage",
        )?;
    }
    Ok(pending)
}

pub fn repair(options: Options<'_>) -> Result<RepairReport> {
    let Options {
        root,
        work,
        version,
        typed_path,
        approved,
        allow_offline_repair,
        password,
    } = options;
    crate::safety_io::separate(root, work)?;
    crate::safety_io::require_supported_paths(root, work)?;
    switch::authorize(root, typed_path, approved)?;
    let _root = crate::safety_io::operation_lock(root)?;
    let _work = crate::safety_io::operation_lock(work)?;
    // Older releases could start a repair during an unfinished full upgrade.
    // Permit only recovery of that existing repair, not a new mutation.
    let pending = pending_for_repair(root, work, version)?;
    crate::component_swap::ensure_no_other_update(
        work,
        crate::component_swap::Component::StorageRepair,
    )?;
    crate::install_registry::claim(root, work, crate::install_registry::Scope::Upgrade)?;
    if switch::journal_path(work).exists() {
        return Err(blocked(
            "finalize or recover the current phpMyAdmin update before repairing storage",
        ));
    }
    let (marker, _) = prepare::verified_preparation(root, work, version)?;
    if !marker.validation_eligible {
        return Err(blocked(
            "resolve preparation blockers before repairing storage",
        ));
    }
    let config = Config::parse(&std::fs::read_to_string(
        marker.prepared_dir.join("config.inc.php"),
    )?)
    .map_err(|_| blocked("storage configuration could not be inspected"))?;
    let (host, port) = storage::local_connection(root, &config)?;
    let user = storage::text_value(&config, "controluser", "")?;
    let database = storage::text_value(&config, "pmadb", "")?;
    if user.is_empty() || database.is_empty() {
        return Err(blocked(
            "storage permission repair requires a configured control account and storage database",
        ));
    }
    if user.eq_ignore_ascii_case("root")
        || ["mysql", "sys", "information_schema", "performance_schema"]
            .iter()
            .any(|s| database.eq_ignore_ascii_case(s))
    {
        return Err(blocked(
            "repair will not grant a root control account or access to a system database",
        ));
    }
    let request = Request {
        action: "grant",
        host: &host,
        port,
        data_dir: root.join("mysql/data").to_string_lossy().into_owned(),
        root_password: password,
        control_user: user,
        control_password: storage::text_value(&config, "controlpass", "")?,
        database,
    };
    marker.verify_files_and_source()?;
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Checking the matched storage account and privilege-table health; cancellation is now disabled");
    // GRANT is atomic per statement. Offline repair must finish or leave a
    // durable recovery stage, rather than being interrupted by Cancel.
    crate::jobs::uncancellable(|| {
        let mut runtime = RealRuntime::new(root, work, &request)?;
        require_running_for_new_repair(pending.is_some(), &mut runtime)?;
        let reply = if pending.is_none() && !runtime.stopped()? {
            Some(run(root, work, &request)?)
        } else {
            None
        };
        let needs_repair = pending.is_some()
            || reply
                .as_ref()
                .is_none_or(|r| r.state == "privilege_table_corrupt");
        if let Some(ref result) = reply {
            if result.state != "granted" && result.state != "privilege_table_corrupt" {
                return Err(reply_error(result));
            }
        }
        let mut backup_dir = None;
        if needs_repair {
            if !allow_offline_repair {
                return Ok(RepairReport { storage_passed: false, permissions_granted: false, needs_privilege_repair: true, backup_dir: pending.map(|j| j.backup_dir), storage: None,
                    message: "Permission repair requires database recovery. Approve the separate backup/offline-repair option to continue; no grant was applied.".into() });
            }
            // Stopping is an SQL SHUTDOWN, but starting again is sc.exe:
            // without both, the repair would leave production MariaDB down.
            if runtime.service.is_none() {
                return Err(blocked(
                    "offline repair needs MariaDB registered as a Windows service for this XAMPP folder (Portable XAMPP isn't supported); nothing was stopped",
                ));
            }
            crate::elevation::require_elevated("Offline storage repair")?;
            validate_layout(
                root,
                &std::fs::read_to_string(root.join("mysql/bin/my.ini"))?,
            )?;
            let continuing = pending.is_some();
            let mut journal = pending.unwrap_or(Journal {
                schema_version: 1,
                xampp_root: root.into(),
                version: version.into(),
                step: Step::Planned,
                backup_dir: super::artifact::work_path(
                    work,
                    &format!("phpmyadmin-storage-backups/{:016x}", rand::random::<u64>()),
                )?,
                inventory: None,
                runtime_binding: runtime.binding()?,
                offline_outcome: None,
            });
            if journal.step < Step::BackedUp {
                require_backup_space(&root.join("mysql/data"), work)?;
            }
            if !continuing {
                crate::component_swap::archive_history(
                    work,
                    &super::artifact::work_path(work, JOURNAL)?,
                )?;
            }
            let outcome = offline_repair(work, &mut journal, &mut runtime)?;
            if outcome == OfflineOutcome::NoDamage {
                return Ok(RepairReport {
                    storage_passed: false, permissions_granted: false, needs_privilege_repair: false,
                    backup_dir: Some(journal.backup_dir), storage: None,
                    message: "The offline tool found no damage in mysql.db; no further repair or grant was performed. MariaDB was started and its identity/health verified. Storage remains unresolved: review the table's upgrade requirements and server diagnostics before retrying. The backup and tool log are retained.".into(),
                });
            }
            backup_dir = Some(journal.backup_dir);
            let result = run(root, work, &request)?;
            if result.state != "granted" {
                return Err(reply_error(&result));
            }
        }
        crate::jobs::report_progress(
            "Storage permissions applied; checking all required release tables",
        );
        let report = storage::check(storage::StorageOptions {
            xampp_root: Some(root),
            work_root: work,
            version,
            root_password: None,
        })?;
        Ok(RepairReport { storage_passed: report.storage_passed, permissions_granted: true, needs_privilege_repair: false, backup_dir, storage: Some(report),
            message: "Scoped storage permissions applied to the verified existing control account. Storage was checked again; runtime validation is still required.".into() })
    })
}

fn reply_error(reply: &Reply) -> MigrateError {
    blocked(&format!("storage permission repair did not complete (state: {}; database error code: {}). No raw server messages or credentials were recorded",
        match reply.state.as_str() {
            "connect_failed" => "administrator connection failed",
            "control_connect_failed" => "control-account login failed; verify the saved control credentials before retrying",
            "control_account_unverified" => "storage target or existing control account could not be verified; check configuration and credentials before retrying",
            "unsupported_privilege_engine" => "unsupported privilege-table engine",
            "privilege_table_corrupt" => "mysql.db still reports corruption; preserve the backup and tool log and inspect the server before attempting another repair",
            "privilege_table_upgrade_required" => "mysql.db reports an upgrade/rebuild requirement; offline corruption repair was refused; review the server's system-table upgrade requirements",
            "privilege_table_unverified" => "mysql.db did not pass its check, but corruption was not confirmed; offline repair was refused; inspect the server diagnostics",
            _ => "account/server verification or grant failed",
        },
        reply.error_code.map(|n| n.to_string()).unwrap_or_else(|| "none".into())))
}

pub struct RecoverOptions<'a> {
    pub root: &'a Path,
    pub work: &'a Path,
    pub typed_path: &'a str,
    pub approved: bool,
    pub password: &'a str,
}

#[derive(Serialize)]
pub struct RecoverReport {
    /// Files in `mysql\data` put back from the backup (the repair tool had
    /// changed them, or they were missing).
    pub restored_files: Vec<PathBuf>,
    pub backup_dir: PathBuf,
    pub message: String,
}

/// Ends an interrupted or failed offline repair without repairing: puts
/// back any file the repair changed, from the verified backup, starts
/// MariaDB and checks it, then closes the repair record. Needs neither the
/// phpMyAdmin preparation nor a working repair tool, so it's always the way
/// back to the database as it was.
pub fn recover_stopped(options: RecoverOptions<'_>) -> Result<RecoverReport> {
    let RecoverOptions {
        root,
        work,
        typed_path,
        approved,
        password,
    } = options;
    crate::safety_io::separate(root, work)?;
    switch::authorize(root, typed_path, approved)?;
    let _root = crate::safety_io::operation_lock(root)?;
    let _work = crate::safety_io::operation_lock(work)?;
    let mut journal = status(root, work)?
        .filter(|j| !j.step.is_closed())
        .ok_or_else(|| blocked("there's no interrupted storage repair to recover"))?;
    crate::elevation::require_elevated("Recovering the storage repair")?;
    let endpoint = crate::production_endpoints::parse_mariadb_endpoint(root);
    let host = if endpoint.host == std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST) {
        "::1"
    } else {
        "127.0.0.1"
    };
    let request = Request {
        action: "health",
        host,
        port: endpoint.port,
        data_dir: root.join("mysql/data").to_string_lossy().into_owned(),
        root_password: password,
        control_user: "",
        control_password: "",
        database: "",
    };
    let mut runtime = RealRuntime::new(root, work, &request)?;
    if runtime.service.is_none() {
        return Err(blocked("recovery needs MariaDB registered as a Windows service for this XAMPP folder; nothing was changed"));
    }
    crate::jobs::uncancellable(|| recover_with(work, &mut journal, &mut runtime, &root.join("mysql/data")))
        .map_err(|error| blocked(&format!("{error}. Storage recovery did not finish; check MariaDB's state in the XAMPP Control Panel and retry recovery after fixing the cause. Preserve the backup in {}", journal.backup_dir.display())))
}

fn repair_target(path: &Path) -> bool {
    let key = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    matches!(
        key.as_str(),
        "mysql/db.mad" | "mysql/db.mai" | "mysql/db.tmd"
    ) || (!key.contains('/') && key.starts_with("aria_log"))
}

/// Only aria_chk's documented targets may differ from the cold backup.
/// Check the entire live tree before restoring anything: a server started
/// outside the app may have committed writes to unrelated tables.
fn require_unchanged_unrepaired_data(inventory: &FileInventory, data: &Path) -> Result<()> {
    let live = FileInventory::capture(data)?;
    let stable = |files: &[crate::file_inventory::InventoryEntry]| {
        files
            .iter()
            .filter(|e| !repair_target(&e.path))
            .map(|e| (e.path.clone(), (e.bytes, e.sha256.clone())))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let known: std::collections::BTreeSet<_> = inventory.files.iter().map(|e| &e.path).collect();
    if inventory.schema_version != 1
        || stable(&inventory.files) != stable(&live.files)
        || live
            .files
            .iter()
            .any(|e| !repair_target(&e.path) && !known.contains(&e.path))
    {
        return Err(blocked("database files outside the mysql.db repair changed or appeared since the backup; MariaDB may have run again. Nothing was restored or repaired. Preserve the live data and backup for manual recovery; restoring this backup could lose newer writes"));
    }
    Ok(())
}

fn recover_with(
    work: &Path,
    journal: &mut Journal,
    runtime: &mut impl Runtime,
    data: &Path,
) -> Result<RecoverReport> {
    let save = |j: &Journal| {
        crate::component_swap::save_journal(&super::artifact::work_path(work, JOURNAL)?, j)
    };
    let mut restored_files = Vec::new();
    require_no_repair_tool(runtime)?;
    if !runtime.stopped()? {
        // Running (started by hand, or the repair's own start went through):
        // nothing can be put back under a live server. If it's healthy, the
        // record is closed and the backup kept.
        runtime.health()?;
        journal.step = Step::Abandoned;
        save(journal)?;
        return Ok(RecoverReport {
            restored_files,
            backup_dir: journal.backup_dir.clone(),
            message: format!(
                "MariaDB is already running and answers; the repair record is closed. If the repair had begun, \
                 mysql.db may differ from the backup kept in {}",
                journal.backup_dir.display()
            ),
        });
    }
    if runtime.binding()? != journal.runtime_binding {
        return Err(blocked(
            "MariaDB's tools, configuration or service changed since the repair began; nothing was changed. \
             Check them, then start MariaDB from the XAMPP Control Panel or `sc start`",
        ));
    }
    if journal.step >= Step::BackedUp {
        let inventory = journal.inventory.as_ref().ok_or_else(|| {
            blocked("the repair's backup inventory is missing; nothing was changed")
        })?;
        let backup = journal.backup_dir.join("data");
        inventory.verify(&backup).map_err(|e| {
            blocked(&format!(
                "the repair's backup doesn't match its inventory ({e}); nothing was changed"
            ))
        })?;
        require_unchanged_unrepaired_data(inventory, data)?;
        for entry in FileInventory::capture(data)?.files {
            if repair_target(&entry.path) && !inventory.files.iter().any(|e| e.path == entry.path) {
                if !runtime.stopped()? {
                    return Err(blocked("MariaDB restarted during recovery; no further files were restored. Stop it and inspect the retained backup before retrying"));
                }
                let displaced = journal
                    .backup_dir
                    .join("recovery-displaced")
                    .join(&entry.path)
                    .with_extension(format!("preserved-{:016x}", rand::random::<u64>()));
                std::fs::create_dir_all(
                    displaced
                        .parent()
                        .ok_or_else(|| blocked("invalid recovery path"))?,
                )?;
                let live = data.join(&entry.path);
                std::fs::copy(&live, &displaced)?;
                if crate::hash::sha256_file(&displaced)? != entry.sha256 {
                    return Err(blocked(
                        "couldn't preserve the repair temporary file; MariaDB is still stopped",
                    ));
                }
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&displaced)?
                    .sync_all()?;
                std::fs::remove_file(live)?;
            }
        }
        for entry in &inventory.files {
            let live = data.join(&entry.path);
            let same = match std::fs::metadata(&live) {
                Ok(_) => crate::hash::sha256_file(&live)? == entry.sha256,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => return Err(e.into()),
            };
            if !same {
                if !runtime.stopped()? {
                    return Err(blocked("MariaDB restarted during recovery; no further files were restored. Stop it and inspect the retained backup before retrying"));
                }
                // Preserve the first live version, including a partial repair,
                // before overwriting. Retries never replace that evidence.
                let displaced = journal
                    .backup_dir
                    .join("recovery-displaced")
                    .join(&entry.path);
                if live.exists() && !displaced.exists() {
                    std::fs::create_dir_all(
                        displaced
                            .parent()
                            .ok_or_else(|| blocked("invalid recovery path"))?,
                    )?;
                    let temporary = displaced
                        .with_extension(format!("preserve-{:016x}.tmp", rand::random::<u64>()));
                    std::fs::copy(&live, &temporary)?;
                    if crate::hash::sha256_file(&temporary)? != crate::hash::sha256_file(&live)? {
                        return Err(blocked("couldn't preserve the live repair file; MariaDB is still stopped and nothing was restored"));
                    }
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(&temporary)?
                        .sync_all()?;
                    crate::safety_io::replace_with_retry(&temporary, &displaced)?;
                }
                if let Some(parent) = live.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::copy(backup.join(&entry.path), &live)?;
                restored_files.push(entry.path.clone());
            }
        }
        inventory.verify(data).map_err(|e| blocked(&format!("the database files don't match the backup after putting it back ({e}); MariaDB is still stopped")))?;
    }
    crate::jobs::report_progress("Starting MariaDB");
    runtime.start()?;
    runtime.health()?;
    journal.step = Step::Abandoned;
    save(journal)?;
    Ok(RecoverReport {
        message: format!(
            "MariaDB is running again as it was before the repair{}; the repair record is closed and the backup kept in {}",
            if restored_files.is_empty() { String::new() } else { format!(" ({} put back from the backup)", crate::plural(restored_files.len(), "file")) },
            journal.backup_dir.display()
        ),
        restored_files,
        backup_dir: journal.backup_dir.clone(),
    })
}

trait Runtime {
    fn data_dir(&self) -> Option<PathBuf> {
        None
    }
    fn binding(&self) -> Result<String>;
    fn stopped(&mut self) -> Result<bool>;
    /// The install's MariaDB service reports STOPPED. Used after a stop that
    /// may have taken effect when `stopped()` can't confirm it.
    fn service_stopped(&mut self) -> Result<bool>;
    fn wait_after_stop_failure(&mut self) -> Result<bool> {
        Ok(matches!(self.stopped(), Ok(true)) || matches!(self.service_stopped(), Ok(true)))
    }
    fn stop(&mut self) -> Result<()>;
    fn backup(&mut self, destination: &Path) -> Result<FileInventory>;
    fn repair(&mut self, backup: &Path) -> Result<OfflineOutcome>;
    fn start(&mut self) -> Result<()>;
    fn health(&mut self) -> Result<()>;
    /// PIDs of Aria tools (`aria_chk` and friends) still running from this
    /// install, e.g. one left by an earlier run of the app that crashed.
    fn repair_tools_running(&mut self) -> Result<Vec<u32>> {
        Ok(Vec::new())
    }
}

/// An earlier repair tool may still be writing mysql.db; restoring files,
/// repairing again or starting MariaDB under it could corrupt the table.
fn require_no_repair_tool(runtime: &mut impl Runtime) -> Result<()> {
    let pids = runtime.repair_tools_running()?;
    if pids.is_empty() {
        return Ok(());
    }
    Err(blocked(&format!(
        "an offline repair tool from this XAMPP's MariaDB is still running (process {}); nothing was restored, repaired or started. Wait for it to finish, or end it in Task Manager, then retry",
        pids.iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

/// `listing` is `PID<TAB>path` lines of running Aria tools: those whose
/// program is under `root`, or can't be read (so can't be ruled out).
fn repair_tool_pids_under(listing: &str, root: &Path) -> Vec<u32> {
    listing
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (pid, path) = line.split_once('\t').unwrap_or((line, ""));
            let pid = pid.trim().parse::<u32>().ok()?;
            let ours = crate::services::path_unreadable(path)
                || crate::services::path_is_strictly_under_root(Path::new(path.trim()), root)
                    .unwrap_or(true);
            ours.then_some(pid)
        })
        .collect()
}

fn require_running_for_new_repair(pending: bool, runtime: &mut impl Runtime) -> Result<()> {
    if !pending && runtime.stopped()? {
        return Err(blocked("MariaDB is stopped and no repair is pending; corruption cannot be inferred from a stopped database. Nothing was repaired or started. Start MariaDB when you intend to use it, then check storage again"));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum ShutdownState {
    Stopped,
    Pending,
    Running,
}

fn wait_shutdown_resolution(
    timeout: Duration,
    mut sample: impl FnMut() -> Result<ShutdownState>,
    mut pause: impl FnMut(),
) -> Result<bool> {
    let started = Instant::now();
    loop {
        match sample()? {
            ShutdownState::Stopped => return Ok(true),
            ShutdownState::Running => return Ok(false),
            ShutdownState::Pending if started.elapsed() >= timeout => {
                return Err(blocked(
                    "the MariaDB service is still in a pending transition",
                ))
            }
            ShutdownState::Pending => pause(),
        }
    }
}

fn offline_repair(
    work: &Path,
    journal: &mut Journal,
    runtime: &mut impl Runtime,
) -> Result<OfflineOutcome> {
    if journal.step.is_closed() {
        return Err(blocked("this storage repair record is already closed; check storage again before starting a new repair"));
    }
    require_no_repair_tool(runtime)?;
    if runtime.binding()? != journal.runtime_binding {
        return Err(blocked("MariaDB tools, configuration or service identity changed since repair began; no recovery action was attempted"));
    }
    let save = |j: &Journal| {
        crate::component_swap::save_journal(&super::artifact::work_path(work, JOURNAL)?, j)
    };
    save(journal)?;
    if journal.step < Step::Repaired {
        if let Err(e) = stop_and_back_up(work, journal, runtime) {
            return Err(restart_if_untouched(work, journal, runtime, e));
        }
        if runtime.binding()? != journal.runtime_binding {
            return Err(blocked("MariaDB repair inputs changed after backup; database left stopped and backup retained"));
        }
        crate::jobs::report_progress("Repairing only the mysql.db Aria privilege table; the original full backup is retained");
        journal.offline_outcome = Some(runtime.repair(&journal.backup_dir)?);
        journal.step = Step::Repaired;
        save(journal)?;
    }
    journal.step = Step::Starting;
    save(journal)?;
    if runtime.binding()? != journal.runtime_binding {
        return Err(blocked(
            "MariaDB startup inputs changed; backup retained and startup refused",
        ));
    }
    crate::jobs::report_progress("Starting the verified database and checking its identity");
    if runtime.stopped()? {
        runtime.start()?;
    }
    runtime.health()?;
    let outcome = journal.offline_outcome.unwrap_or(OfflineOutcome::Repaired);
    journal.step = if outcome == OfflineOutcome::NoDamage {
        Step::Abandoned
    } else {
        Step::Complete
    };
    save(journal)?;
    Ok(outcome)
}

/// Space a stopped-database backup needs beyond the data itself.
const BACKUP_SPACE_MARGIN: u64 = 256 << 20;

/// Refuses, before MariaDB is stopped, when the work folder's drive can't
/// hold a full copy of `data`: a backup that fails part-way would otherwise
/// be found only after the sites are down.
pub(crate) fn require_backup_space(data: &Path, work: &Path) -> Result<()> {
    match backup_space_problem(
        crate::disk::checked_dir_size(data)?,
        crate::disk::free_space(work),
    ) {
        Some(problem) => Err(MigrateError::GateBlocked(problem)),
        None => Ok(()),
    }
}

fn backup_space_problem(data_bytes: u64, free: Option<u64>) -> Option<String> {
    let needed = data_bytes.saturating_add(BACKUP_SPACE_MARGIN);
    // Unknown counts as too little: the backup runs with MariaDB stopped.
    let Some(free) = free else {
        return Some("couldn't read the free space on the work folder's drive for the full database backup the repair makes first; nothing was stopped".into());
    };
    (free < needed).then(|| {
        format!(
            "not enough free space on the work folder's drive for the full database backup the repair makes first \
             ({} MB needed, {} MB free); nothing was stopped",
            needed >> 20,
            free >> 20
        )
    })
}

/// Up to the start of the repair: stop, back up, verify. Nothing in the
/// database has changed yet when this fails.
fn stop_and_back_up(work: &Path, journal: &mut Journal, runtime: &mut impl Runtime) -> Result<()> {
    let save = |j: &Journal| {
        crate::component_swap::save_journal(&super::artifact::work_path(work, JOURNAL)?, j)
    };
    {
        if journal.step >= Step::BackedUp {
            if !runtime.stopped()? {
                return Err(blocked("MariaDB ran again after the repair backup; resume refused without stopping it. Use storage recovery to close the record while it is running, or preserve the live data for manual recovery"));
            }
            let inventory = journal
                .inventory
                .as_ref()
                .ok_or_else(|| blocked("verified backup is missing"))?;
            // The production runtime supplies the live datadir. Fake runtimes
            // can omit it when they never write database files.
            if let Some(data) = runtime.data_dir() {
                require_unchanged_unrepaired_data(inventory, &data)?;
            }
        }
        if journal.step < Step::Stopped {
            journal.step = Step::Stopping;
            save(journal)?;
        }
        if !runtime.stopped()? {
            runtime.stop()?;
        }
        if !runtime.stopped()? {
            return Err(blocked(
                "database is not fully stopped; no offline copy or repair is allowed",
            ));
        }
        if journal.step < Step::BackedUp {
            journal.step = Step::Stopped;
            save(journal)?;
            if journal.backup_dir.exists() {
                // Preserve an interrupted copy; never overwrite or mistake it
                // for a complete backup on retry.
                journal.backup_dir = super::artifact::work_path(
                    work,
                    &format!("phpmyadmin-storage-backups/{:016x}", rand::random::<u64>()),
                )?;
                save(journal)?;
            }
            crate::jobs::report_progress(
                "Backing up the complete stopped database and verifying every file",
            );
            journal.inventory = Some(runtime.backup(&journal.backup_dir)?);
            journal.step = Step::BackedUp;
            save(journal)?;
        }
        journal
            .inventory
            .as_ref()
            .ok_or_else(|| blocked("verified backup is missing"))?
            .verify(&journal.backup_dir.join("data"))?;
        if !runtime.stopped()? {
            return Err(blocked(
                "database restarted before offline repair; backup retained",
            ));
        }
        let previous = journal.step;
        journal.step = Step::Repairing;
        if let Err(error) = save(journal) {
            journal.step = previous;
            return Err(error);
        }
    }
    Ok(())
}

/// After `stop_and_back_up` failed: if the repair hadn't begun, the
/// database is as it was, so it's started again rather than left down, and
/// the journal closes as `Abandoned` (a new attempt stops and backs up afresh;
/// a partial backup folder is kept, never reused). From `Repairing` on, or
/// when the MariaDB tools, config or service changed, it stays stopped for
/// recovery, as before.
fn restart_if_untouched(
    work: &Path,
    journal: &mut Journal,
    runtime: &mut impl Runtime,
    error: MigrateError,
) -> MigrateError {
    if journal.step >= Step::Repairing {
        return error;
    }
    // A shutdown may have taken effect even though the stop reported an
    // error (it timed out, or the process check failed): the service state
    // decides then. Only a database known to be down is started.
    let down = match runtime.wait_after_stop_failure() {
        Ok(down) => down,
        Err(state_error) => return blocked(&format!("{error}. Nothing was repaired, but MariaDB shutdown is still pending or unconfirmed ({state_error}); recovery remains open. Wait for the service to settle, then use storage recovery or start MariaDB from the XAMPP Control Panel")),
    };
    if !down {
        return if journal.step >= Step::Stopping {
            blocked(&format!(
                "{error}. Nothing was repaired. MariaDB was asked to shut down and its state couldn't be \
                 confirmed: check the MariaDB service (XAMPP Control Panel or `sc query`), start it if it's \
                 stopped, then retry the repair"
            ))
        } else {
            error
        };
    }
    if !runtime
        .binding()
        .is_ok_and(|b| b == journal.runtime_binding)
    {
        return blocked(&format!(
            "{error}. Nothing was repaired, but MariaDB is stopped and its tools, configuration or service \
             changed since the repair began, so it wasn't started automatically; check them, then start \
             MariaDB from the XAMPP Control Panel or `sc start`"
        ));
    }
    crate::jobs::report_progress("Nothing was repaired; starting MariaDB again");
    if let Err(start_error) = runtime.start() {
        return blocked(&format!("{error}. Nothing was repaired, but MariaDB couldn't be started again ({start_error}); start it from the XAMPP Control Panel or `sc start`, or retry storage recovery"));
    }
    match runtime.health() {
        Ok(()) => {
            journal.step = Step::Abandoned;
            let saved = super::artifact::work_path(work, JOURNAL)
                .and_then(|path| crate::component_swap::save_journal(&path, journal));
            let note = match saved {
                Ok(()) => String::new(),
                Err(e) => format!(" (the repair journal couldn't be updated: {e})"),
            };
            blocked(&format!(
                "{error}. Nothing was repaired and MariaDB was started again{note}; fix the cause and retry the repair"
            ))
        }
        Err(health_error) => blocked(&format!(
            "{error}. Nothing was repaired. MariaDB's start request succeeded, but its identity/health could not be verified ({health_error}); the service may be running. Recovery remains open; inspect it in the XAMPP Control Panel and retry storage recovery"
        )),
    }
}

struct RealRuntime<'a, 'b> {
    root: &'a Path,
    work: &'a Path,
    request: &'a Request<'b>,
    service: Option<String>,
    service_image: Option<String>,
    #[cfg(test)]
    tracked_fixture: Option<&'a crate::owned_process::OwnedProcess>,
}
impl<'a, 'b> RealRuntime<'a, 'b> {
    fn new(root: &'a Path, work: &'a Path, request: &'a Request<'b>) -> Result<Self> {
        let services = crate::discover::list_services_via_sc()?;
        let matches: Vec<_> = services
            .iter()
            .filter(|s| {
                crate::services::find_owned_service(
                    std::slice::from_ref(s),
                    root,
                    "mysql/bin/mysqld.exe",
                )
                .is_ok()
            })
            .collect();
        if matches.len() > 1 {
            return Err(blocked("ambiguous MariaDB services; no repair was started"));
        }
        Ok(Self {
            root,
            work,
            request,
            service: matches.first().map(|s| s.name.clone()),
            service_image: matches.first().map(|s| s.image_path.clone()),
            #[cfg(test)]
            tracked_fixture: None,
        })
    }
    fn request(&self, action: &str) -> Result<Reply> {
        run(
            self.root,
            self.work,
            &Request {
                action,
                host: self.request.host,
                port: self.request.port,
                data_dir: self.request.data_dir.clone(),
                root_password: self.request.root_password,
                control_user: self.request.control_user,
                control_password: self.request.control_password,
                database: self.request.database,
            },
        )
    }
    fn tool(&self, action: &str, log: &Path) -> Result<()> {
        let output = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)?;
        let mut child = crate::platform::command(self.root.join("mysql/bin/aria_chk.exe"))
            .args(["--no-defaults", action])
            .arg(format!(
                "--datadir={}",
                self.root.join("mysql/data").display()
            ))
            .arg(self.root.join("mysql/data/mysql/db.MAI"))
            .current_dir(self.root.join("mysql/data"))
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .spawn()?;
        // Ends with this app, so a crash can't leave the tool writing
        // mysql.db while recovery restores files or starts MariaDB.
        if let Err(e) = crate::owned_process::end_with_this_process(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(blocked(&format!(
                "the offline repair tool couldn't be tied to this app ({e}) and was ended; MariaDB is still stopped and the backup is retained. To get MariaDB running as it was before the repair, use \"Put the database back and start MariaDB\" (CLI: phpmyadmin storage-recover)"
            )));
        }
        let deadline = Instant::now() + Duration::from_secs(300);
        loop {
            if let Some(status) = child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(blocked("offline mysql.db repair/check failed; MariaDB is still stopped. The full backup and repair-tool log are retained. To get MariaDB running as it was before the repair, use \"Put the database back and start MariaDB\" (CLI: phpmyadmin storage-recover)"))
                };
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(blocked(
                    "offline mysql.db tool timed out; MariaDB is still stopped and the backup is retained. To get MariaDB running as it was before the repair, use \"Put the database back and start MariaDB\" (CLI: phpmyadmin storage-recover)",
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Runtime for RealRuntime<'_, '_> {
    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.root.join("mysql/data"))
    }
    fn binding(&self) -> Result<String> {
        let mut hashes = vec![];
        for path in [
            "mysql/bin/my.ini",
            "mysql/bin/mysqld.exe",
            "mysql/bin/aria_chk.exe",
        ] {
            hashes.push(crate::hash::sha256_file(&self.root.join(path))?);
        }
        Ok(crate::hash::sha256_bytes(&serde_json::to_vec(&(
            hashes,
            &self.service,
            &self.service_image,
        ))?))
    }
    fn stopped(&mut self) -> Result<bool> {
        #[cfg(test)]
        if let Some(original) = self.tracked_fixture {
            let restarted = crate::owned_process::OwnedProcess::load(
                &self.work.join("storage-repair-mysqld.json"),
            );
            let owned = restarted.as_ref().unwrap_or(original);
            assert!(owned.belongs_to(self.root, &self.root.join("mysql/bin/my.ini"), "mysqld.exe"));
            return Ok(!owned.matches()
                && std::net::TcpListener::bind((self.request.host, self.request.port)).is_ok());
        }
        // This install's server only: a MySQL or MariaDB of another product,
        // another XAMPP or this app's recovery copy must not make a stopped
        // database look running (it would never be started again). A process
        // whose path can't be read still counts, to stay conservative.
        let ours = crate::services::database_processes_under(self.root).map_err(|e| {
            blocked(&format!(
                "could not verify MariaDB process state ({e}); offline repair refused"
            ))
        })?;
        Ok(ours.is_empty()
            && std::net::TcpListener::bind((self.request.host, self.request.port)).is_ok())
    }
    fn service_stopped(&mut self) -> Result<bool> {
        #[cfg(test)]
        if self.tracked_fixture.is_some() {
            return self.stopped();
        }
        let Some(name) = &self.service else {
            return Ok(false);
        };
        let services = crate::discover::list_services_via_sc()?;
        Ok(services
            .iter()
            .any(|s| &s.name == name && s.state.eq_ignore_ascii_case("stopped")))
    }
    fn wait_after_stop_failure(&mut self) -> Result<bool> {
        wait_shutdown_resolution(
            Duration::from_secs(60),
            || {
                if matches!(self.stopped(), Ok(true)) || matches!(self.service_stopped(), Ok(true))
                {
                    return Ok(ShutdownState::Stopped);
                }
                let Some(name) = &self.service else {
                    return Ok(ShutdownState::Running);
                };
                let services = crate::discover::list_services_via_sc()?;
                let service = services
                    .iter()
                    .find(|service| &service.name == name)
                    .ok_or_else(|| blocked("the MariaDB service disappeared during shutdown"))?;
                match service
                    .state
                    .to_ascii_lowercase()
                    .replace([' ', '_'], "")
                    .as_str()
                {
                    "stopped" => Ok(ShutdownState::Stopped),
                    "running" => Ok(ShutdownState::Running),
                    "stoppending" | "startpending" => Ok(ShutdownState::Pending),
                    _ => Err(blocked(
                        "the MariaDB service state could not be confirmed after shutdown",
                    )),
                }
            },
            || std::thread::sleep(Duration::from_millis(200)),
        )
    }
    fn stop(&mut self) -> Result<()> {
        let result = self.request("shutdown")?;
        if !matches!(result.state.as_str(), "shutdown" | "shutdown_requested") {
            return Err(reply_error(&result));
        }
        // A lost SQL reply after SHUTDOWN does not prove that it failed.
        // Confirm process/port exit, with the same slow-shutdown allowance
        // as component updates, before backing up or running offline tools.
        let deadline = Instant::now() + Duration::from_secs(300);
        while Instant::now() < deadline {
            if self.stopped()? {
                std::thread::sleep(Duration::from_millis(500));
                if self.stopped()? {
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err(blocked(
            "MariaDB did not stop cleanly; no backup or repair was attempted",
        ))
    }
    fn backup(&mut self, destination: &Path) -> Result<FileInventory> {
        if destination.exists() {
            return Err(blocked(
                "backup destination already exists; preserve it and retry recovery",
            ));
        }
        let source = self.root.join("mysql/data");
        reject_links(&source)?;
        let inventory = FileInventory::capture(&source)?;
        let data = destination.join("data");
        // The whole data folder, `mysql.user`'s password hashes included.
        crate::safety_io::create_private_dir(destination, "the storage repair's backup folder")?;
        std::fs::create_dir_all(&data)?;
        for entry in walkdir::WalkDir::new(&source).min_depth(1) {
            let entry =
                entry.map_err(|_| blocked("database backup directories could not be read"))?;
            if entry.file_type().is_dir() {
                std::fs::create_dir_all(
                    data.join(
                        entry
                            .path()
                            .strip_prefix(&source)
                            .map_err(|_| blocked("invalid database backup path"))?,
                    ),
                )?;
            }
        }
        for (index, entry) in inventory.files.iter().enumerate() {
            if index % 100 == 0 && !self.stopped()? {
                return Err(blocked(
                    "database restarted during backup; no repair was attempted",
                ));
            }
            let target = data.join(&entry.path);
            std::fs::create_dir_all(target.parent().unwrap())?;
            std::fs::copy(source.join(&entry.path), target)?;
        }
        inventory.verify(&data)?;
        inventory.verify(&source)?;
        if !self.stopped()? {
            return Err(blocked(
                "database restarted during backup verification; no repair was attempted",
            ));
        }
        Ok(inventory)
    }
    fn repair(&mut self, backup: &Path) -> Result<OfflineOutcome> {
        if !self.stopped()? {
            return Err(blocked("MariaDB is running; offline repair refused"));
        }
        reject_links(&self.root.join("mysql/data"))?;
        let log = backup.join("repair-tool.log");
        if self.tool("--check", &log).is_ok() {
            return Ok(OfflineOutcome::NoDamage);
        }
        self.tool("--recover", &log)?;
        self.tool("--check", &log)?;
        Ok(OfflineOutcome::Repaired)
    }
    fn start(&mut self) -> Result<()> {
        if let Some(service) = &self.service {
            let status = crate::platform::output_with_timeout(
                crate::platform::command("sc.exe").args(["start", service]),
                crate::platform::SHORT_TIMEOUT,
            )?
            .status;
            // 1056 ERROR_SERVICE_ALREADY_RUNNING: e.g. a resumed repair whose
            // earlier start succeeded; the health check that follows decides.
            if !status.success() && status.code() != Some(1056) {
                return Err(blocked(&format!("MariaDB service {service} could not be started (service-control exit code {}); the backup is retained. Retry storage repair/recovery or inspect the service in the XAMPP Control Panel", status.code().map_or_else(|| "unknown".into(), |code| code.to_string()))));
            }
        } else {
            // Only the opt-in disposable-database qualification gets here:
            // the repair itself refuses to start without a service.
            let log_path =
                super::artifact::work_path(self.work, "reports/storage-repair-startup.log")?;
            std::fs::create_dir_all(log_path.parent().unwrap())?;
            let log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_path)?;
            let mut child = crate::platform::command(self.root.join("mysql/bin/mysqld.exe"))
                .arg(format!(
                    "--defaults-file={}",
                    self.root.join("mysql/bin/my.ini").display()
                ))
                .arg("--standalone")
                .current_dir(self.root.join("mysql/bin"))
                .env_remove("MYSQL_PWD")
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                .spawn()?;
            // Do not leave a potentially failed startup as an untracked child.
            let owned = crate::owned_process::OwnedProcess::capture(
                child.id(),
                &self.root.join("mysql/bin/mysqld.exe"),
                &self.root.join("mysql/bin/my.ini"),
            )?;
            owned.save(&super::artifact::work_path(
                self.work,
                "storage-repair-mysqld.json",
            )?)?;
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                if child.try_wait()?.is_some() {
                    return Err(blocked("MariaDB exited at startup; backup retained; inspect the storage repair startup log"));
                }
                if owned.owns_port(self.request.port) {
                    break;
                }
                if Instant::now() > deadline {
                    return Err(blocked("MariaDB startup listener was not verified; backup and process record retained"));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        Ok(())
    }
    fn health(&mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut last = "no health response".to_owned();
        while Instant::now() < deadline {
            match self.request("health") {
                Ok(result) if result.state == "healthy" => return Ok(()),
                Ok(result) => last = reply_error(&result).to_string(),
                Err(error) => last = error.to_string(),
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Err(blocked(&format!("database identity/health check did not pass ({last}); MariaDB may be running. The backup and recovery record are retained; inspect the service and retry storage repair/recovery")))
    }
    fn repair_tools_running(&mut self) -> Result<Vec<u32>> {
        let mut cmd = crate::platform::powershell(
            "$ErrorActionPreference='Stop'; Get-CimInstance Win32_Process -Filter \"Name LIKE 'aria[_]%'\" | ForEach-Object { Write-Output (\"{0}`t{1}\" -f $_.ProcessId, $_.ExecutablePath) }",
        );
        let out = run_repair_tool_probe(&mut cmd, crate::platform::PROBE_TIMEOUT)?;
        if !out.status.success() {
            return Err(blocked(
                "could not check for a running repair tool (PowerShell failed); nothing was changed",
            ));
        }
        Ok(repair_tool_pids_under(
            &String::from_utf8_lossy(&out.stdout),
            self.root,
        ))
    }
}

/// Runs the running-repair-tool probe with a deadline; a hang or Cancel is a
/// refusal that changes nothing.
fn run_repair_tool_probe(
    cmd: &mut std::process::Command,
    timeout: Duration,
) -> Result<std::process::Output> {
    crate::platform::output_with_timeout(cmd, timeout).map_err(|e| {
        blocked(&format!(
            "could not check for a running repair tool ({e}); nothing was changed"
        ))
    })
}

fn validate_layout(root: &Path, ini: &str) -> Result<()> {
    reject_links(&root.join("mysql"))?;
    let mut server = false;
    let mut datadir = None;
    for line in ini
        .lines()
        .map(str::trim)
        .filter(|s| !s.starts_with(['#', ';']))
    {
        if line.starts_with('!') {
            return Err(blocked(
                "MariaDB option includes require qualification before automatic repair",
            ));
        }
        if line.starts_with('[') {
            server = line.eq_ignore_ascii_case("[mysqld]");
            if !server
                && ![
                    "[client]",
                    "[mysql]",
                    "[mysqldump]",
                    "[mysqladmin]",
                    "[mysqlhotcopy]",
                    "[myisamchk]",
                    "[isamchk]",
                    "[aria_chk]",
                ]
                .iter()
                .any(|section| line.eq_ignore_ascii_case(section))
            {
                return Err(blocked("additional MariaDB option groups require qualification before automatic repair"));
            }
            continue;
        }
        if server {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim().eq_ignore_ascii_case("datadir") {
                    if datadir.is_some() {
                        return Err(blocked("ambiguous MariaDB datadir"));
                    }
                    datadir = Some(value.trim().trim_matches(['"', '\'']));
                }
            }
        }
    }
    let data = datadir
        .ok_or_else(|| blocked("MariaDB datadir must be explicit before automatic repair"))?;
    if crate::safety_io::normalized(Path::new(data))?
        != crate::safety_io::normalized(&root.join("mysql/data"))?
    {
        return Err(blocked(
            "automatic privilege repair requires this installation's standard mysql/data folder",
        ));
    }
    for file in [
        "mysql/data/mysql/db.MAI",
        "mysql/data/mysql/db.MAD",
        "mysql/bin/aria_chk.exe",
        "mysql/bin/mysqld.exe",
    ] {
        if !root.join(file).is_file() {
            return Err(blocked("automatic repair requires a complete local Aria privilege table and matching tools"));
        }
    }
    Ok(())
}

fn reject_links(root: &Path) -> Result<()> {
    for entry in walkdir::WalkDir::new(root) {
        let entry = entry.map_err(|_| blocked("repair paths could not be inspected"))?;
        let metadata = std::fs::symlink_metadata(entry.path())?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(blocked(
                    "reparse points are not supported in database repair paths",
                ));
            }
        }
        if metadata.file_type().is_symlink() {
            return Err(blocked("links are not supported in database repair paths"));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn qualify_offline_fixture(
    root: &Path,
    work: &Path,
    request: &Request<'_>,
    owned: &crate::owned_process::OwnedProcess,
) {
    // Called only by the opt-in, owned disposable database qualification.
    // Never resolves, stops or starts Windows services.
    let mut runtime = RealRuntime {
        root,
        work,
        request,
        service: None,
        service_image: None,
        tracked_fixture: Some(owned),
    };
    runtime.stop().unwrap();
    assert!(runtime.stopped().unwrap());
    validate_layout(
        root,
        &std::fs::read_to_string(root.join("mysql/bin/my.ini")).unwrap(),
    )
    .unwrap();
    let data_file = root.join("mysql/data/mysql/db.MAD");
    let mut bytes = std::fs::read(&data_file).unwrap();
    assert!(bytes.len() > 1024);
    bytes[1024] ^= 0x55;
    std::fs::write(&data_file, &bytes).unwrap();
    assert!(
        runtime
            .tool("--check", &work.join("fixture-corruption.log"))
            .is_err(),
        "fixture corruption must be detected before testing recovery"
    );
    let mut journal = Journal {
        schema_version: 1,
        xampp_root: root.into(),
        version: "5.2.3".into(),
        step: Step::Planned,
        backup_dir: work.join("phpmyadmin-storage-backups/0123456789abcdef"),
        inventory: None,
        runtime_binding: runtime.binding().unwrap(),
        offline_outcome: None,
    };
    struct Cleanup<'a> {
        root: &'a Path,
        work: &'a Path,
    }
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            if let Some(owned) = crate::owned_process::OwnedProcess::load(
                &self.work.join("storage-repair-mysqld.json"),
            ) {
                if owned.belongs_to(self.root, &self.root.join("mysql/bin/my.ini"), "mysqld.exe") {
                    let _ = owned.stop();
                }
            }
        }
    }
    let _cleanup = Cleanup { root, work };
    offline_repair(work, &mut journal, &mut runtime).unwrap();
    assert!(journal.step == Step::Complete);
    assert_eq!(
        std::fs::read(journal.backup_dir.join("data/mysql/db.MAD")).unwrap(),
        bytes
    );
    assert_eq!(run(root, work, request).unwrap().state, "granted");
    // The non-privilege user table and its row must survive offline repair.
    let mut query = crate::platform::command(root.join("mysql/bin/mysql.exe"));
    query
        .args([
            "--no-defaults",
            "--protocol=tcp",
            "--host=127.0.0.1",
            &format!("--port={}", request.port),
            "--user=root",
            "-N",
            "-B",
        ])
        .env_remove("MYSQL_PWD");
    assert_eq!(
        storage::run_bounded(
            &mut query,
            b"SELECT id FROM phpmyadmin_fixture.custom_bookmark;".to_vec(),
            Duration::from_secs(15)
        )
        .unwrap(),
        b"7\r\n"
    );
    runtime.stop().unwrap();
}

#[cfg(test)]
#[path = "storage_repair_tests.rs"]
mod tests;

#[cfg(test)]
mod interrupted_repair_tests {
    use super::*;

    #[test]
    fn repair_temp_files_do_not_block_recovery_but_other_new_files_do() {
        let data = std::env::temp_dir().join(format!(
            "storage-repair-temp-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(data.join("mysql")).unwrap();
        std::fs::write(data.join("mysql/db.MAD"), b"original").unwrap();
        let inventory = FileInventory::capture(&data).unwrap();
        std::fs::write(data.join("mysql/db.TMD"), b"temporary").unwrap();
        std::fs::write(data.join("aria_log.00000001"), b"temporary").unwrap();
        require_unchanged_unrepaired_data(&inventory, &data).unwrap();
        std::fs::write(data.join("mysql/other.TMD"), b"new data").unwrap();
        assert!(require_unchanged_unrepaired_data(&inventory, &data).is_err());
        std::fs::remove_dir_all(data).unwrap();
    }
}
