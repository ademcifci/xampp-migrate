use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::discover::discover_with_password;
use crate::hash::sha256_file;
use crate::jobs::{mysqldump_database, robocopy_backup_files};
use crate::manifest::{BackupManifest, DatabaseExportRecord, FileCopySummary, WorkspaceLayout};

#[derive(Clone)]
pub struct BackupOptions {
    pub xampp_root: Option<PathBuf>,
    pub work_root: PathBuf,
    pub databases: Vec<String>,
    pub exclude_databases: Vec<String>,
    pub skip_file_copy: bool,
    pub db_password: Option<String>,
    /// When false (default), failed SQL exports do not update `latest-backup.json`.
    pub allow_partial_exports: bool,
    /// Databases the cutover wizard's `HandleCorruptDatabases` step confirmed
    /// are known to be corrupt beyond repair and deliberately excluded. Must
    /// be a subset of `exclude_databases`, checked before it changes the
    /// manifest's scope (see `build_manifest`). Any other caller (Autopilot,
    /// the manual Prepare page) leaves this empty and keeps today's
    /// `SelectedDatabases` behavior for whatever it excludes.
    pub confirmed_corrupt_exclusions: Vec<String>,
    /// Also back up Mailpit's messages (`mailpit\data\mailpit.db*`). Off by
    /// default: they are test mail. Refused while Mailpit is running, since
    /// a copy of its database taken then may be incomplete.
    pub include_mailpit_messages: bool,
}

/// Discovery result plus the locks that keep production and the work folder
/// to this backup until the session is dropped.
struct BackupSession {
    include_kept_php_versions: bool,
    install: crate::discover::XamppInstall,
    _production: crate::safety_io::OperationGuard,
    _work: crate::safety_io::OperationGuard,
    _operation: crate::safety_io::OperationGuard,
}

fn begin_backup_session(opts: &BackupOptions) -> std::io::Result<BackupSession> {
    let source = opts
        .xampp_root
        .clone()
        .map(Ok)
        .unwrap_or_else(crate::discover::auto_detect_root)
        .map_err(std::io::Error::other)?;
    crate::safety_io::separate(&source, &opts.work_root)?;
    crate::safety_io::require_supported_paths(&source, &opts.work_root)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let production = crate::safety_io::operation_lock(&source)?;
    let work = crate::safety_io::operation_lock(&opts.work_root)?;
    let operation = crate::work_root_guard::assert_independent_work_root_access(
        &opts.work_root,
        "run a backup",
    )
    .map_err(|e| std::io::Error::other(e.to_string()))?;
    let password = opts
        .db_password
        .clone()
        .or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok());
    let install = discover_with_password(Some(&source), password.as_deref())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::NotFound, e.to_string()))?;
    if opts.databases.is_empty() {
        if let Some(error) = &install.database_discovery_error {
            return Err(std::io::Error::other(format!(
                "database discovery failed before backup: {error}"
            )));
        }
    }
    Ok(BackupSession {
        include_kept_php_versions: crate::php_update::kept::backup_requested(),
        install,
        _production: production,
        _work: work,
        _operation: operation,
    })
}

/// New timestamped folder under `work_root/backups/`, readable only by
/// SYSTEM, Administrators and this account. A backup holds the HTTPS private
/// key (written privately in the install), every database's SQL and
/// `wp-config.php` passwords; without this the copies would take the work
/// folder's permissions, which at a drive root let every account read them.
pub fn new_backup_dir(work_root: &Path) -> std::io::Result<PathBuf> {
    let layout = WorkspaceLayout::new(work_root.to_path_buf());
    layout.ensure_dirs()?;
    let stamp = Utc::now().format("%Y%m%d-%H%M%S-%f");
    let backup_dir = layout.backups.join(stamp.to_string());
    std::fs::create_dir_all(&backup_dir)?;
    if let Err(e) = crate::safety_io::restrict_dir_to_owner_and_admins(&backup_dir) {
        let _ = std::fs::remove_dir(&backup_dir);
        return Err(std::io::Error::other(format!(
            "couldn't make the backup folder {} private ({e}); nothing was backed up",
            backup_dir.display()
        )));
    }
    Ok(backup_dir)
}

/// Exports databases into `backup_dir`. Updates `latest-backup.json` only when
/// exports are acceptable for [`BackupOptions::allow_partial_exports`].
pub fn run_backup_databases(
    opts: &BackupOptions,
    backup_dir: &Path,
) -> std::io::Result<BackupManifest> {
    let session = begin_backup_session(opts)?;
    let needed = backup_bytes_needed(&session.install.root, true)?;
    check_backup_capacity(
        &session.install.root,
        &opts.work_root,
        needed,
        crate::disk::free_space(&opts.work_root),
    )?;
    backup_databases_in(&session, opts, backup_dir)
}

/// Copies XAMPP files into `backup_dir`. Does not touch `latest-backup.json`:
/// the backup is not usable until `run_backup_databases` has run.
pub fn run_backup_files(
    opts: &BackupOptions,
    backup_dir: &Path,
) -> std::io::Result<BackupManifest> {
    let session = begin_backup_session(opts)?;
    let needed = backup_bytes_needed(&session.install.root, false)?;
    check_backup_capacity(
        &session.install.root,
        &opts.work_root,
        needed,
        crate::disk::free_space(&opts.work_root),
    )?;
    backup_files_in(&session, opts, backup_dir)
}

fn backup_databases_in(
    session: &BackupSession,
    opts: &BackupOptions,
    backup_dir: &Path,
) -> std::io::Result<BackupManifest> {
    let (records, server_datadir) = export_databases(backup_dir, &session.install, opts)?;
    // A manifest that exists but can't be read would drop the file-copy
    // record, and verify would then skip every file check.
    let existing_manifest = if BackupManifest::path_in(backup_dir).exists() {
        Some(BackupManifest::load(backup_dir).map_err(std::io::Error::other)?)
    } else {
        None
    };
    let existing_file_copy = existing_manifest.as_ref().and_then(|m| m.file_copy.clone());
    let mut manifest = build_manifest(session.install.clone(), opts, records, existing_file_copy);
    if let Some(old) = existing_manifest {
        manifest.notes.extend(
            old.notes
                .into_iter()
                .filter(|n| n.starts_with("Kept PHP versions:")),
        );
    }
    if let Some(dir) = server_datadir {
        manifest.notes.push(format!(
            "The SQL exports were taken from the database server that reported serving the data folder {dir} \
             (checked to be this install's before any export)."
        ));
    }
    manifest.save(backup_dir)?;
    maybe_update_latest_backup_pointer(
        &opts.work_root,
        backup_dir,
        &manifest,
        opts.allow_partial_exports,
    )?;
    Ok(manifest)
}

fn backup_files_in(
    session: &BackupSession,
    opts: &BackupOptions,
    backup_dir: &Path,
) -> std::io::Result<BackupManifest> {
    if !backup_dir.is_dir() {
        return Err(std::io::Error::other(format!(
            "backup folder not found: {}",
            backup_dir.display()
        )));
    }
    let mut manifest = if BackupManifest::path_in(backup_dir).exists() {
        BackupManifest::load(backup_dir).map_err(std::io::Error::other)?
    } else {
        build_manifest(session.install.clone(), opts, vec![], None)
    };
    if manifest.file_copy.is_some() && backup_dir.join("files").is_dir() {
        return Ok(manifest);
    }
    let file_copy = copy_xampp_files(
        backup_dir,
        &session.install.root,
        &opts.work_root,
        opts.include_mailpit_messages,
        session.include_kept_php_versions,
    )?;
    manifest.file_copy = Some(file_copy);
    manifest
        .notes
        .retain(|n| !n.starts_with("Kept PHP versions:"));
    manifest.notes.push(crate::php_update::kept::backup_note(
        &session.install.root,
        session.include_kept_php_versions,
    )?);
    crate::jobs::report_progress("Building backup file inventory (hashing copied files)…");
    crate::file_inventory::FileInventory::capture(&backup_dir.join("files"))?
        .save(&backup_dir.join("file-inventory.json"))?;
    manifest.save(backup_dir)?;
    Ok(manifest)
}

/// Room the backup needs on the work folder's drive, beyond what is free:
/// the file copy (the install minus its data folder) and the SQL exports
/// (estimated by the data folder's size), plus a margin.
const BACKUP_MARGIN: u64 = 1 << 30;

fn backup_bytes_needed(root: &Path, skip_file_copy: bool) -> std::io::Result<u64> {
    let data = root.join("mysql").join("data");
    let data_size = if data.is_dir() {
        crate::disk::checked_dir_size(&data)?
    } else {
        0
    };
    let files = if skip_file_copy {
        0
    } else {
        let kept = root.join(crate::php_update::kept::DIRECTORY);
        let excluded_kept = if !crate::php_update::kept::backup_requested() && kept.exists() {
            crate::disk::checked_dir_size(&kept)?
        } else {
            0
        };
        crate::disk::checked_dir_size(root)?
            .saturating_sub(data_size)
            .saturating_sub(excluded_kept)
    };
    Ok(files + data_size + BACKUP_MARGIN)
}

/// Refuses before anything is written when the work folder's drive can't
/// hold the backup, or its free space can't be read. On the live install's
/// drive a full disk would also stop the running server and sites.
fn check_backup_capacity(
    root: &Path,
    work_root: &Path,
    needed: u64,
    free: Option<u64>,
) -> std::io::Result<()> {
    let shared = if crate::disk::same_drive(root, work_root) {
        " (the same drive as the live install)"
    } else {
        ""
    };
    let free = free.ok_or_else(|| {
        std::io::Error::other(format!(
            "the free space on the work folder's drive{shared} can't be read, so the backup could fill it; nothing was backed up"
        ))
    })?;
    if free < needed {
        return Err(std::io::Error::other(format!(
            "not enough free space on the work folder's drive{shared} for the backup ({} MB needed, {} MB free); \
             nothing was backed up",
            needed >> 20,
            free >> 20
        )));
    }
    Ok(())
}

pub fn run_backup(opts: BackupOptions) -> std::io::Result<(PathBuf, BackupManifest)> {
    let session = begin_backup_session(&opts)?;
    let needed = backup_bytes_needed(&session.install.root, opts.skip_file_copy)?;
    check_backup_capacity(
        &session.install.root,
        &opts.work_root,
        needed,
        crate::disk::free_space(&opts.work_root),
    )?;
    let work_root = opts.work_root.clone();
    let backup_dir = new_backup_dir(&work_root)?;
    let result = if opts.skip_file_copy {
        backup_databases_in(&session, &opts, &backup_dir)
    } else {
        backup_files_in(&session, &opts, &backup_dir)
            .and_then(|_| backup_databases_in(&session, &opts, &backup_dir))
    };
    if result.is_err() {
        // A failed or cancelled backup is no backup: removed so it can't
        // become "latest" or keep its partial copy filling the drive. The
        // error says why it failed.
        let _ = std::fs::remove_dir_all(&backup_dir);
        clear_latest_backup_pointer_if(&work_root, &backup_dir);
    }
    result.map(|manifest| (backup_dir, manifest))
}

const LATEST_BACKUP_FILE: &str = "latest-backup.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LatestBackupPointer {
    path: PathBuf,
    created_at: DateTime<Utc>,
}

pub fn backup_dir_within_work_root(work_root: &Path, backup_dir: &Path) -> std::io::Result<bool> {
    let root = crate::safety_io::normalized(work_root)?;
    let dir = crate::safety_io::normalized(backup_dir)?;
    Ok(dir.starts_with(&root))
}

fn write_latest_backup_pointer(work_root: &Path, backup_dir: &Path) -> std::io::Result<()> {
    if !backup_dir_within_work_root(work_root, backup_dir)? {
        return Err(std::io::Error::other(
            "backup folder must be inside the work folder",
        ));
    }
    let pointer = LatestBackupPointer {
        path: backup_dir.to_path_buf(),
        created_at: Utc::now(),
    };
    let path = work_root.join(LATEST_BACKUP_FILE);
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&pointer)?)?;
    Ok(())
}

/// Only a full-install backup (every database and the file copy) becomes
/// latest: a database-only or selected-database backup must never stand in
/// for one behind staging or a full upgrade.
fn maybe_update_latest_backup_pointer(
    work_root: &Path,
    backup_dir: &Path,
    manifest: &BackupManifest,
    allow_partial_exports: bool,
) -> std::io::Result<()> {
    if !manifest.is_full_install_scope() {
        return Ok(());
    }
    let failed = manifest.databases.iter().filter(|d| !d.success).count();
    if failed == 0 || allow_partial_exports {
        write_latest_backup_pointer(work_root, backup_dir)
    } else {
        Ok(())
    }
}

fn clear_latest_backup_pointer_if(work_root: &Path, backup_dir: &Path) {
    let path = work_root.join(LATEST_BACKUP_FILE);
    if !path.is_file() {
        return;
    }
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(pointer) = serde_json::from_str::<LatestBackupPointer>(&raw) {
            if pointer.path == backup_dir {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

fn backup_from_pointer(work_root: &Path) -> Option<PathBuf> {
    let path = work_root.join(LATEST_BACKUP_FILE);
    let raw = std::fs::read_to_string(&path).ok()?;
    let pointer: LatestBackupPointer = serde_json::from_str(&raw).ok()?;
    let dir = pointer.path;
    if !backup_dir_within_work_root(work_root, &dir).unwrap_or(false) {
        return None;
    }
    let full = BackupManifest::load(&dir).is_ok_and(|m| m.is_full_install_scope());
    if is_finished_backup_dir(&dir) && full {
        Some(dir)
    } else {
        None
    }
}

/// A backup whose database step has run: it has a manifest and an `sql/`
/// folder (created even when there are no databases). A folder left after
/// only the file copy has a manifest but no `sql/`.
fn is_finished_backup_dir(dir: &Path) -> bool {
    dir.is_dir() && BackupManifest::path_in(dir).is_file() && dir.join("sql").is_dir()
}

fn cancelled_io() -> std::io::Error {
    std::io::Error::other(crate::error::MigrateError::Cancelled.to_string())
}

/// Two spellings of the same data folder (slash style, case, a trailing
/// separator) are the same folder.
fn same_datadir(reported: &str, expected: &str) -> bool {
    use crate::mariadb_update::switch::datadir_key;
    !reported.trim().is_empty() && datadir_key(reported) == datadir_key(expected)
}

/// Asks the server that answers at the install's own endpoint which data
/// folder it serves, and refuses unless that is this install's. With
/// MariaDB stopped, another server with the same root credentials (a second
/// XAMPP copy started by hand) could answer on the port, and every dump
/// would be of the wrong data under this install's name. `None`: the install
/// has no MariaDB client, so there is no server to ask.
fn require_server_is_the_installs(
    root: &Path,
    password: Option<&str>,
) -> std::io::Result<Option<String>> {
    if !root.join("mysql").join("bin").join("mysql.exe").is_file() {
        return Ok(None);
    }
    let endpoint = crate::production_endpoints::parse_mariadb_endpoint(root);
    let expected = crate::phpmyadmin_update::schema::expected_data_dir(root);
    let reply = crate::mariadb_update::switch::sql_at(
        root,
        "mysql.exe",
        &endpoint,
        password,
        &["-N", "-B", "--raw", "-e", "SELECT @@datadir"],
    )
    .map_err(|e| {
        std::io::Error::other(format!(
            "couldn't ask the database server on port {} which data folder it serves ({e}), so it can't be \
             confirmed to be this install's; nothing was backed up",
            endpoint.port
        ))
    })?;
    let reported = reply
        .lines()
        .next()
        .unwrap_or("")
        .trim_end_matches('\r')
        .trim()
        .to_string();
    if !same_datadir(&reported, &expected) {
        return Err(std::io::Error::other(format!(
            "the database server answering on port {} serves {}, not this install's data folder {expected}. \
             Another MariaDB (a second XAMPP copy started by hand, say) is answering there, so a backup from it \
             would be of the wrong data. Stop it and start this install's MariaDB, then back up again; nothing \
             was backed up",
            endpoint.port,
            if reported.is_empty() { "an unreadable data folder" } else { reported.as_str() }
        )));
    }
    Ok(Some(reported))
}

/// Each database's data and index size as the server reports it. Counts
/// InnoDB tables kept in the shared `ibdata1` too, which a folder size misses.
pub(crate) const DATABASE_SIZES_SQL: &str =
    "SELECT TABLE_SCHEMA, COALESCE(SUM(DATA_LENGTH + INDEX_LENGTH), 0) \
     FROM information_schema.TABLES GROUP BY TABLE_SCHEMA";

/// [`DATABASE_SIZES_SQL`] from the install's server; `None` if it can't be
/// read, and the folder sizes are used instead.
fn server_database_sizes(
    root: &Path,
    password: Option<&str>,
) -> Option<std::collections::HashMap<String, u64>> {
    let endpoint = crate::production_endpoints::parse_mariadb_endpoint(root);
    let listed = crate::mariadb_update::switch::sql_at(
        root,
        "mysql.exe",
        &endpoint,
        password,
        &["-N", "-B", "-e", DATABASE_SIZES_SQL],
    )
    .ok()?;
    parse_database_sizes(&listed)
}

/// `name<TAB>bytes` lines; `None` if any line isn't.
fn parse_database_sizes(listed: &str) -> Option<std::collections::HashMap<String, u64>> {
    listed
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let (name, bytes) = line.rsplit_once('\t')?;
            Some((name.trim().to_owned(), bytes.trim().parse::<u64>().ok()?))
        })
        .collect()
}

/// The folder MariaDB keeps `name` in under the data folder: ASCII letters,
/// digits and `_` as they are, any other ASCII character as `@00XX` (`my-site`
/// is `my@002dsite`). `None` for a non-ASCII name, whose encoding isn't
/// reproduced here.
fn mariadb_folder_name(name: &str) -> Option<String> {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else if c.is_ascii() {
            out.push_str(&format!("@{:04x}", c as u32));
        } else {
            return None;
        }
    }
    Some(out)
}

/// A text dump with `--hex-blob` can be about twice the size of the
/// database's data, so that is what is reserved for it. The server's own
/// figure (data plus indexes) is used when it was read; otherwise the size of
/// the database's folder. A database neither gives a size for is estimated
/// by the whole data folder, so the check can't pass on a zero.
fn export_estimate(
    sizes: Option<&std::collections::HashMap<String, u64>>,
    datadir: &Path,
    name: &str,
) -> u64 {
    let reported = sizes.and_then(|sizes| {
        sizes.get(name).copied().or_else(|| {
            sizes
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, b)| *b)
        })
    });
    if let Some(bytes) = reported {
        return bytes.saturating_mul(2);
    }
    let folder = mariadb_folder_name(name)
        .map(|n| datadir.join(n))
        .filter(|dir| dir.is_dir());
    match folder {
        Some(dir) => crate::disk::checked_dir_size(&dir)
            .unwrap_or(0)
            .saturating_mul(2),
        None => crate::disk::checked_dir_size(datadir).unwrap_or(0),
    }
}

/// Room for one more export, checked just before it starts: the work
/// folder's drive is often the live install's, and the exports so far have
/// used some of what the start-of-backup check found.
fn check_export_space(free: Option<u64>, estimate: u64, name: &str) -> std::io::Result<()> {
    let needed = estimate.saturating_add(BACKUP_MARGIN);
    match free {
        None => Err(std::io::Error::other(format!(
            "the free space on the work folder's drive can't be read, so exporting {name} could fill it; it was not exported"
        ))),
        Some(free) if free < needed => Err(std::io::Error::other(format!(
            "not enough free space is left on the work folder's drive to export {name} (about {} MB needed with \
             the safety margin, {} MB free); it was not exported. Exports made so far are kept in this backup",
            needed >> 20,
            free >> 20
        ))),
        Some(_) => Ok(()),
    }
}

fn export_databases(
    backup_dir: &Path,
    install: &crate::discover::XamppInstall,
    opts: &BackupOptions,
) -> std::io::Result<(Vec<DatabaseExportRecord>, Option<String>)> {
    let backup_dir = backup_dir.to_path_buf();
    let sql_dir = backup_dir.join("sql");
    std::fs::create_dir_all(&sql_dir)?;

    let mut records = Vec::new();
    let password = opts
        .db_password
        .clone()
        .or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok());
    let server_datadir = require_server_is_the_installs(&install.root, password.as_deref())?;
    let datadir = PathBuf::from(crate::phpmyadmin_update::schema::expected_data_dir(
        &install.root,
    ));
    let sizes = server_datadir
        .as_ref()
        .and_then(|_| server_database_sizes(&install.root, password.as_deref()));

    // Everything the server has, not discovery's user-database view: a
    // backup without `mysql` loses every account and grant.
    let db_list = if opts.databases.is_empty() {
        crate::discover::list_backup_databases_with_password(&install.root, password.as_deref())
            .map_err(|e| {
                std::io::Error::other(format!("couldn't list the databases to back up: {e}"))
            })?
    } else {
        opts.databases.clone()
    };

    let total = db_list.len();
    for (i, name) in db_list.into_iter().enumerate() {
        if crate::jobs::cancel_requested() {
            return Err(cancelled_io());
        }
        crate::jobs::report_progress(&format!("Exporting database {} of {total}: {name}", i + 1));
        if opts
            .exclude_databases
            .iter()
            .any(|e| e.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        if !is_safe_db_name(&name) {
            records.push(DatabaseExportRecord {
                name: name.clone(),
                sql_file: PathBuf::new(),
                bytes: 0,
                sha256: String::new(),
                success: false,
                error: Some("this tool can't export a database whose name has / or \\, starts with -, or holds control characters; export it by hand".into()),
            });
            continue;
        }
        let sql_file = sql_dir.join(format!("database-{i:04}.sql"));
        if let Err(e) = check_export_space(
            crate::disk::free_space(&opts.work_root),
            export_estimate(sizes.as_ref(), &datadir, &name),
            &name,
        ) {
            records.push(DatabaseExportRecord {
                name: name.clone(),
                sql_file: sql_file.clone(),
                bytes: 0,
                sha256: String::new(),
                success: false,
                error: Some(e.to_string()),
            });
            continue;
        }
        let dump_result = mysqldump_database(&install.root, &name, &sql_file, password.as_deref());
        match dump_result {
            Ok(()) => {
                let bytes = std::fs::metadata(&sql_file)?.len();
                let sha256 = sha256_file(&sql_file)?;
                records.push(DatabaseExportRecord {
                    name: name.clone(),
                    sql_file: sql_file
                        .strip_prefix(&backup_dir)
                        .unwrap_or(&sql_file)
                        .to_path_buf(),
                    bytes,
                    sha256,
                    success: true,
                    error: None,
                });
            }
            Err(crate::error::MigrateError::Cancelled) => return Err(cancelled_io()),
            Err(e) => {
                records.push(DatabaseExportRecord {
                    name: name.clone(),
                    sql_file: sql_file.clone(),
                    bytes: 0,
                    sha256: String::new(),
                    success: false,
                    error: Some(e.to_string()),
                });
            }
        }
    }
    Ok((records, server_datadir))
}

fn copy_xampp_files(
    backup_dir: &Path,
    xampp_root: &Path,
    work_root: &Path,
    include_mailpit_messages: bool,
    include_kept_php_versions: bool,
) -> std::io::Result<FileCopySummary> {
    let kept_source = xampp_root.join(crate::php_update::kept::DIRECTORY);
    let kept_inventory = if include_kept_php_versions && kept_source.exists() {
        Some(crate::file_inventory::FileInventory::capture(&kept_source)?)
    } else {
        None
    };
    // robocopy /XJ skips junctions without counting them as failed, so a
    // junction deeper than its own short scan would leave its contents out
    // of a backup reported complete. Same check as the full upgrade's.
    if let Some(reason) = crate::cutover::backup_link_blocker(xampp_root) {
        return Err(std::io::Error::other(reason));
    }
    // Only mysql\data is left out (the exports cover it); a data folder
    // elsewhere in the install would be copied file by file while live.
    if let Some(reason) = live_datadir_inside_install(xampp_root)? {
        return Err(std::io::Error::other(reason));
    }
    let files_dest = backup_dir.join("files");
    let log_path = backup_dir.join("robocopy.log");
    if include_mailpit_messages {
        // A copy of the database taken while Mailpit writes it may be
        // incomplete.
        let exe = crate::mailpit_update::layout::exe(xampp_root);
        refuse_if_mailpit_runs(&crate::module_process::LiveProcesses, &exe)?;
    }
    let copy = robocopy_backup_files(
        xampp_root,
        &files_dest,
        &log_path,
        Some(work_root),
        include_mailpit_messages,
        include_kept_php_versions,
    )
    .map_err(|e| std::io::Error::other(e.to_string()))?;
    crate::jobs::require_robocopy_integrity(&copy, "backup file copy")
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    if let Some(inventory) = kept_inventory {
        inventory.verify(&files_dest.join(crate::php_update::kept::DIRECTORY))?;
    }
    // robocopy /XJ left these out; their folders were copied at the real
    // path. Recorded so the restore guide can say how to make them again.
    let (htdocs_links, _) = crate::htdocs_links::scan(&xampp_root.join("htdocs"))
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(FileCopySummary {
        tool: "robocopy".into(),
        exit_code: copy.exit_code,
        log_path: log_path
            .strip_prefix(backup_dir)
            .unwrap_or(&log_path)
            .to_path_buf(),
        dirs_copied: copy.dirs_copied,
        files_copied: copy.files_copied,
        files_skipped: copy.files_skipped,
        files_failed: copy.files_failed,
        htdocs_links,
    })
}

/// Refuses when Mailpit runs, and when that can't be checked (fail closed).
fn refuse_if_mailpit_runs(
    procs: &dyn crate::module_process::ProcessControl,
    exe: &Path,
) -> std::io::Result<()> {
    match procs.find(exe) {
        Ok(found) if found.is_empty() => Ok(()),
        Ok(_) => Err(std::io::Error::other(
            "Mailpit is running, so a copy of its messages could be incomplete. Stop Mailpit first (Components, then Mailpit test mail, Stop), or leave its messages out of the backup",
        )),
        Err(_) => Err(std::io::Error::other(
            "I couldn't check whether Mailpit is running, so its messages were not copied. Try again, or leave its messages out of the backup",
        )),
    }
}

/// A MariaDB data folder inside the install other than `mysql\data`: the
/// file copy would copy it while the server writes it. One outside the
/// install isn't copied at all (the exports cover the databases). An
/// unreadable my.ini can't be checked, so it refuses.
fn live_datadir_inside_install(root: &Path) -> std::io::Result<Option<String>> {
    let ini = root.join("mysql").join("bin").join("my.ini");
    let text = match std::fs::read_to_string(&ini) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(std::io::Error::other(format!(
                "{} can't be read to find the data folder ({e})",
                ini.display()
            )))
        }
    };
    let Some(datadir) =
        crate::mariadb_update::ini::server_option(&text, "datadir").filter(|d| !d.is_empty())
    else {
        return Ok(None);
    };
    let mysql = root.join("mysql");
    let datadir = if Path::new(&datadir).is_absolute() {
        PathBuf::from(&datadir)
    } else {
        mysql.join(&datadir)
    };
    // Lexical: the folder may be on a drive that isn't there.
    let key = |p: &Path| -> std::io::Result<String> {
        let mut out = String::new();
        for part in std::path::absolute(p)?.components() {
            match part {
                std::path::Component::ParentDir => {
                    if let Some(i) = out.rfind('\\') {
                        out.truncate(i);
                    }
                }
                std::path::Component::CurDir => {}
                other => {
                    if !out.is_empty() && !out.ends_with('\\') {
                        out.push('\\');
                    }
                    out.push_str(&other.as_os_str().to_string_lossy().to_lowercase());
                }
            }
        }
        Ok(out)
    };
    let (data, root_key, default_key) = (key(&datadir)?, key(root)?, key(&mysql.join("data"))?);
    let inside = data == root_key || data.starts_with(&format!("{root_key}\\"));
    let default = data == default_key;
    let datadir = PathBuf::from(&datadir);
    Ok((inside && !default).then(|| {
        format!(
            "my.ini keeps MariaDB's data in {}, inside the install but not in mysql\\data; the file backup would copy \
             it while MariaDB writes it. Move it into mysql\\data, or back up the databases only (--skip-file-copy)",
            datadir.display()
        )
    }))
}

/// Said in the manifest and by Verify: what "COMPLETE" does not mean.
pub(crate) const HOT_BACKUP_NOTE: &str = "The exports and the file copy are taken while the server runs. \
     InnoDB tables are dumped in one transaction, but MyISAM/Aria tables (and the `mysql` schema) and htdocs \
     are not point-in-time consistent. A full upgrade covers the data with its own cold snapshot.";

fn build_manifest(
    install: crate::discover::XamppInstall,
    opts: &BackupOptions,
    records: Vec<DatabaseExportRecord>,
    file_copy: Option<FileCopySummary>,
) -> BackupManifest {
    BackupManifest {
        schema_version: BackupManifest::SCHEMA_VERSION,
        created_at: Utc::now(),
        xampp_root: install.root.clone(),
        install_snapshot: install,
        databases: records,
        excluded_databases: opts.exclude_databases.clone(),
        file_copy,
        notes: vec![
            "mysql/data was excluded from file copy; use SQL exports for databases.".into(),
            "tmp (live sessions and uploads) was excluded from the file copy.".into(),
            "The mysql export holds accounts and grants for this MariaDB version; see docs/OPERATOR.md before importing it into another version.".into(),
            "Production credentials are supplied in memory or through XAMPP_TOOLBOX_DB_PASSWORD; never recorded in this manifest.".into(),
            HOT_BACKUP_NOTE.into(),
        ],
        scope: if opts.databases.is_empty() && opts.exclude_databases.is_empty() {
            crate::manifest::BackupScope::AllDatabases
        } else if opts.databases.is_empty()
            && !opts.exclude_databases.is_empty()
            && opts
                .exclude_databases
                .iter()
                .all(|e| opts.confirmed_corrupt_exclusions.iter().any(|c| c.eq_ignore_ascii_case(e)))
        {
            // Every exclusion was explicitly confirmed as a known-corrupt
            // database via the cutover wizard's HandleCorruptDatabases step
            // (opts.databases.is_empty() rules out a selected-subset backup
            // that happens to also set this list) — still a full backup for
            // cutover purposes, just missing what this tool couldn't fix.
            crate::manifest::BackupScope::FullExceptConfirmedCorrupt
        } else {
            crate::manifest::BackupScope::SelectedDatabases
        },
    }
}

/// Names this tool exports (files are named by index, so a name never
/// becomes a path). MariaDB allows 64 characters, not bytes. `/` and `\`,
/// a leading `-` (read as an option) and control characters stay
/// unsupported: such a database is recorded as a failed export, so the
/// backup is labelled partial rather than leaving it out.
fn is_safe_db_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 64
        && !name.contains(['\\', '/'])
        && !name.starts_with('-')
        && !name.chars().any(|c| c.is_control())
}

/// How to pick a backup folder when `latest-backup.json` is missing or stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatestBackupPolicy {
    /// Only `work_root/latest-backup.json` when it points at a valid manifest.
    PointerOnly,
    /// Pointer first; otherwise exactly one manifest under `backups/`, or an error if ambiguous.
    PreferPointer,
}

/// Resolves the latest backup directory. After every successful `run_backup`,
/// `latest-backup.json` is authoritative; without it, only a single manifest
/// folder under `backups/` is accepted — never lexicographic guessing.
pub fn resolve_latest_backup(
    work_root: &Path,
    policy: LatestBackupPolicy,
) -> std::io::Result<Option<PathBuf>> {
    if let Some(dir) = backup_from_pointer(work_root) {
        return Ok(Some(dir));
    }
    match policy {
        LatestBackupPolicy::PointerOnly => Ok(None),
        LatestBackupPolicy::PreferPointer => resolve_unique_backup_under_backups(work_root),
    }
}

fn resolve_unique_backup_under_backups(work_root: &Path) -> std::io::Result<Option<PathBuf>> {
    let backups = work_root.join("backups");
    if !backups.is_dir() {
        return Ok(None);
    }
    // Without the pointer, only a full-install backup whose exports all
    // succeeded can be picked: a partial or database-only one never is.
    let mut dirs: Vec<PathBuf> = Vec::new();
    for path in std::fs::read_dir(&backups)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| is_finished_backup_dir(p))
    {
        // A manifest that can't be read is not "not the latest": picking an
        // older backup instead would hide that the newest one is damaged.
        match BackupManifest::load(&path) {
            Ok(m) if m.is_full_install_scope() && m.is_complete() => dirs.push(path),
            Ok(_) => {}
            Err(e) => {
                return Err(std::io::Error::other(format!(
                    "{} has a damaged backup manifest ({e}), so the latest backup can't be told; name a backup \
                     explicitly, or remove that folder if it is not needed",
                    path.display()
                )))
            }
        }
    }
    match dirs.len() {
        0 => Ok(None),
        1 => Ok(Some(dirs[0].clone())),
        n => Err(std::io::Error::other(format!(
            "ambiguous backups: {n} folders under {} contain a manifest but {} is missing or stale; \
             run backup again, pass an explicit backup path, or remove stray folders",
            backups.display(),
            LATEST_BACKUP_FILE
        ))),
    }
}

pub fn resolve_latest_backup_migrate(
    work_root: &Path,
    policy: LatestBackupPolicy,
) -> crate::Result<Option<PathBuf>> {
    resolve_latest_backup(work_root, policy)
        .map_err(|e| crate::error::MigrateError::GateBlocked(e.to_string()))
}

/// `explicit` when given (resolution is not attempted, so an ambiguous
/// `backups/` folder can't block a named backup); otherwise the latest backup
/// under `policy`.
pub fn explicit_or_latest_backup(
    explicit: Option<PathBuf>,
    work_root: &Path,
    policy: LatestBackupPolicy,
) -> std::io::Result<Option<PathBuf>> {
    match explicit {
        Some(dir) => Ok(Some(dir)),
        None => resolve_latest_backup(work_root, policy),
    }
}

/// Prefer-pointer resolution; errors when multiple manifest folders exist without a pointer.
pub fn latest_backup_dir(work_root: &Path) -> std::io::Result<Option<PathBuf>> {
    resolve_latest_backup(work_root, LatestBackupPolicy::PreferPointer)
}

/// A full-install backup's manifest (every database and the file copy),
/// for this module's tests and others that need a backup on disk.
#[cfg(test)]
pub(crate) const EMPTY_MANIFEST_FOR_TESTS: &str = r#"{"schema_version":2,"created_at":"2026-01-01T00:00:00Z","xampp_root":"C:\\xampp","install_snapshot":{"root":"C:\\xampp","apache":null,"mysql":null,"php":null,"htdocs":"C:\\xampp\\htdocs","services":[],"detected_databases":[]},"databases":[],"excluded_databases":[],"notes":[],"scope":"all_databases","file_copy":{"tool":"robocopy","exit_code":1,"log_path":"robocopy.log","dirs_copied":0,"files_copied":0,"files_skipped":0,"files_failed":0}}"#;

#[cfg(test)]
mod tests {
    struct BrokenProcesses;
    impl crate::module_process::ProcessControl for BrokenProcesses {
        fn start_detached(
            &self,
            _: &Path,
            _: &[String],
            _: &Path,
        ) -> crate::Result<crate::module_process::Started> {
            unreachable!()
        }
        fn find(&self, _: &Path) -> crate::Result<Vec<crate::module_process::Running>> {
            Err(crate::error::MigrateError::Other("no listing".into()))
        }
        fn stop(&self, _: &Path) -> crate::Result<crate::module_process::StopOutcome> {
            unreachable!()
        }
    }

    #[test]
    fn mailpit_messages_are_refused_when_the_running_check_fails() {
        let err = refuse_if_mailpit_runs(&BrokenProcesses, Path::new("mailpit.exe"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("couldn't check"), "{err}");
    }

    use super::*;

    /// A full-install backup's manifest (every database and the file copy).
    const EMPTY_MANIFEST: &str = super::EMPTY_MANIFEST_FOR_TESTS;

    fn fake_install() -> crate::discover::XamppInstall {
        crate::discover::XamppInstall {
            root: PathBuf::from(r"C:\xampp"),
            apache: None,
            mysql: None,
            php: None,
            htdocs: PathBuf::from(r"C:\xampp\htdocs"),
            services: Vec::new(),
            detected_databases: Vec::new(),
            database_discovery_error: None,
        }
    }

    fn base_opts() -> BackupOptions {
        BackupOptions {
            xampp_root: None,
            work_root: PathBuf::from("W"),
            databases: Vec::new(),
            exclude_databases: Vec::new(),
            skip_file_copy: false,
            db_password: None,
            allow_partial_exports: false,
            confirmed_corrupt_exclusions: Vec::new(),
            include_mailpit_messages: false,
        }
    }

    #[test]
    fn a_non_ascii_install_root_refuses_backup_with_the_path_wording() {
        let mut opts = base_opts();
        opts.xampp_root = Some(PathBuf::from(r"D:\Développement\xampp"));
        let error = begin_backup_session(&opts).err().unwrap().to_string();
        assert!(
            error.contains("plain ASCII") && error.contains("nothing was changed"),
            "{error}"
        );
        assert!(error.contains("XAMPP folders"), "{error}");
    }

    #[test]
    fn excluding_without_confirmation_stays_selected_databases_scope() {
        let mut opts = base_opts();
        opts.exclude_databases = vec!["broken".into()];
        let manifest = build_manifest(fake_install(), &opts, vec![], None);
        assert_eq!(
            manifest.scope,
            crate::manifest::BackupScope::SelectedDatabases
        );
        assert!(!manifest.is_full_install_scope());
    }

    #[test]
    fn excluding_every_confirmed_corrupt_database_is_full_except_confirmed_corrupt_scope() {
        let mut opts = base_opts();
        opts.exclude_databases = vec!["broken".into(), "ALSOBROKEN".into()];
        opts.confirmed_corrupt_exclusions = vec!["BROKEN".into(), "alsobroken".into()];
        let manifest = build_manifest(
            fake_install(),
            &opts,
            vec![],
            Some(crate::manifest::FileCopySummary {
                tool: "robocopy".into(),
                exit_code: 1,
                log_path: PathBuf::from("robocopy.log"),
                dirs_copied: None,
                files_copied: None,
                files_skipped: None,
                files_failed: Some(0),
                htdocs_links: Vec::new(),
            }),
        );
        assert_eq!(
            manifest.scope,
            crate::manifest::BackupScope::FullExceptConfirmedCorrupt
        );
        assert!(manifest.is_full_install_scope());
    }

    #[test]
    fn excluding_a_database_not_in_the_confirmed_list_falls_back_to_selected_databases() {
        let mut opts = base_opts();
        opts.exclude_databases = vec!["broken".into(), "not_confirmed".into()];
        opts.confirmed_corrupt_exclusions = vec!["broken".into()];
        let manifest = build_manifest(fake_install(), &opts, vec![], None);
        assert_eq!(
            manifest.scope,
            crate::manifest::BackupScope::SelectedDatabases
        );
    }

    #[test]
    fn only_a_complete_full_install_backup_can_be_picked_without_the_pointer() {
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-full-only-{:016x}",
            rand::random::<u64>()
        ));
        let full: serde_json::Value = serde_json::from_str(EMPTY_MANIFEST).unwrap();
        let variant = |name: &str, edit: &dyn Fn(&mut serde_json::Value)| {
            let dir = work.join("backups").join(name);
            std::fs::create_dir_all(dir.join("sql")).unwrap();
            let mut manifest = full.clone();
            edit(&mut manifest);
            std::fs::write(
                BackupManifest::path_in(&dir),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            dir
        };
        let older = variant("1-older", &|m| {
            m.as_object_mut().unwrap().remove("scope");
        });
        let selected = variant("2-selected", &|m| m["scope"] = "selected_databases".into());
        let database_only = variant("3-database-only", &|m| {
            m["file_copy"] = serde_json::Value::Null
        });
        let partial = variant("4-partial", &|m| {
            m["databases"] = serde_json::json!([{"name":"shop","sql_file":"","bytes":0,"sha256":"","success":false,"error":"failed"}]);
        });
        assert_eq!(
            latest_backup_dir(&work).unwrap(),
            None,
            "none of these is a full, complete backup"
        );
        // Nor can the pointer name one.
        for dir in [&older, &selected, &database_only] {
            write_latest_backup_pointer(&work, dir).unwrap();
            assert_eq!(
                resolve_latest_backup(&work, LatestBackupPolicy::PointerOnly).unwrap(),
                None,
                "{}",
                dir.display()
            );
        }
        write_latest_backup_pointer(&work, &partial).unwrap();
        assert_eq!(resolve_latest_backup(&work, LatestBackupPolicy::PointerOnly).unwrap().as_deref(), Some(partial.as_path()),
            "an accepted partial (--allow-partial) full-install backup stays pointed at; verify reports it");
        let good = variant("5-full", &|_| {});
        std::fs::remove_file(work.join(LATEST_BACKUP_FILE)).unwrap();
        assert_eq!(
            latest_backup_dir(&work).unwrap().as_deref(),
            Some(good.as_path())
        );
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn a_backup_that_wont_fit_or_whose_free_space_is_unknown_refuses_first() {
        let root = Path::new(r"D:\xampp");
        let work = Path::new(r"D:\xampp-work");
        check_backup_capacity(root, work, 10 << 30, Some(11 << 30)).unwrap();
        let short = check_backup_capacity(root, work, 10 << 30, Some(9 << 30))
            .unwrap_err()
            .to_string();
        assert!(
            short.contains("same drive as the live install")
                && short.contains("nothing was backed up"),
            "{short}"
        );
        let unknown = check_backup_capacity(root, Path::new(r"E:\work"), 1, None)
            .unwrap_err()
            .to_string();
        assert!(
            unknown.contains("can't be read") && !unknown.contains("same drive"),
            "{unknown}"
        );
        // Estimate: the install minus its data folder, plus the data again for
        // the exports, plus the margin.
        let base =
            std::env::temp_dir().join(format!("xampp-backup-size-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(base.join("mysql/data")).unwrap();
        std::fs::create_dir_all(base.join("htdocs")).unwrap();
        std::fs::write(base.join("mysql/data/ibdata1"), vec![0u8; 3000]).unwrap();
        std::fs::write(base.join("htdocs/index.php"), vec![0u8; 500]).unwrap();
        assert_eq!(
            backup_bytes_needed(&base, false).unwrap(),
            3500 + BACKUP_MARGIN
        );
        assert_eq!(
            backup_bytes_needed(&base, true).unwrap(),
            3000 + BACKUP_MARGIN
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_live_data_folder_elsewhere_in_the_install_blocks_the_file_copy() {
        let root = std::env::temp_dir().join(format!(
            "xampp-backup-datadir-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        assert_eq!(
            live_datadir_inside_install(&root).unwrap(),
            None,
            "no my.ini"
        );
        let ini = |datadir: &str| {
            std::fs::write(
                root.join("mysql/bin/my.ini"),
                format!("[mysqld]\ndatadir=\"{datadir}\"\n"),
            )
            .unwrap()
        };
        ini(&root
            .join("mysql/data")
            .display()
            .to_string()
            .replace('\\', "/"));
        assert_eq!(
            live_datadir_inside_install(&root).unwrap(),
            None,
            "the default"
        );
        ini(&root
            .join("databases")
            .display()
            .to_string()
            .replace('\\', "/"));
        assert!(live_datadir_inside_install(&root)
            .unwrap()
            .is_some_and(|r| r.contains("inside the install")));
        ini("E:/elsewhere/data");
        assert_eq!(
            live_datadir_inside_install(&root).unwrap(),
            None,
            "outside the install isn't copied"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn labels_say_what_a_backup_holds_without_claiming_verification() {
        let mut manifest: BackupManifest = serde_json::from_str(EMPTY_MANIFEST).unwrap();
        manifest
            .databases
            .push(crate::manifest::DatabaseExportRecord {
                name: "mysql".into(),
                sql_file: "sql/database-0000.sql".into(),
                bytes: 1,
                sha256: "x".into(),
                success: true,
                error: None,
            });
        assert_eq!(
            manifest.summary_label(),
            "COMPLETE BACKUP (not verified yet; run verify)"
        );
        assert!(manifest.is_full_install_scope());
        manifest.file_copy = None;
        assert!(manifest.summary_label().starts_with("DATABASES ONLY"));
        manifest.scope = crate::manifest::BackupScope::SelectedDatabases;
        assert!(manifest
            .summary_label()
            .starts_with("SELECTED DATABASES ONLY"));
        manifest.scope = crate::manifest::BackupScope::Unrecorded;
        assert!(manifest
            .summary_label()
            .contains("accounts and grants were not included"));
        assert!(!manifest.is_full_install_scope());
    }

    /// A backup folder as the database step leaves it: manifest plus `sql/`.
    fn write_finished_backup(dir: &Path) {
        std::fs::create_dir_all(dir.join("sql")).unwrap();
        std::fs::write(BackupManifest::path_in(dir), EMPTY_MANIFEST).unwrap();
    }

    #[test]
    fn latest_backup_pointer_preferred_over_lexicographic_sort() {
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-latest-backup-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let backups = work.join("backups");
        let older = backups.join("20260101-000000");
        let newer = backups.join("20990101-000000");
        let pointed = backups.join("20260201-000000");
        std::fs::create_dir_all(&older).unwrap();
        std::fs::create_dir_all(&newer).unwrap();
        std::fs::create_dir_all(&pointed).unwrap();
        for dir in [&older, &newer, &pointed] {
            write_finished_backup(dir);
        }
        write_latest_backup_pointer(&work, &pointed).unwrap();
        assert_eq!(
            latest_backup_dir(&work).ok().flatten().as_deref(),
            Some(pointed.as_path())
        );
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn folder_with_only_the_file_copy_is_not_a_backup() {
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-files-only-backup-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let finished = work.join("backups").join("20260101-000000");
        write_finished_backup(&finished);
        // Left by the file-copy step when the database step failed: a
        // manifest but no sql/. It must neither count nor make it ambiguous.
        let files_only = work.join("backups").join("20260102-000000");
        std::fs::create_dir_all(&files_only).unwrap();
        std::fs::write(BackupManifest::path_in(&files_only), EMPTY_MANIFEST).unwrap();
        assert_eq!(
            latest_backup_dir(&work).unwrap().as_deref(),
            Some(finished.as_path())
        );
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn ambiguous_backups_without_pointer_errors() {
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-ambiguous-backup-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let backups = work.join("backups");
        for name in ["20260101-000000", "20260102-000000"] {
            let dir = backups.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            write_finished_backup(&dir);
        }
        let err = latest_backup_dir(&work).expect_err("two manifests without pointer");
        assert!(err.to_string().contains("ambiguous"), "{err}");
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn explicit_backup_path_wins_over_ambiguous_backups() {
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-explicit-backup-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let named = work.join("backups").join("20260101-000000");
        write_finished_backup(&named);
        write_finished_backup(&work.join("backups").join("20260102-000000"));
        for policy in [
            LatestBackupPolicy::PointerOnly,
            LatestBackupPolicy::PreferPointer,
        ] {
            assert_eq!(
                explicit_or_latest_backup(Some(named.clone()), &work, policy).unwrap(),
                Some(named.clone())
            );
        }
        assert!(explicit_or_latest_backup(None, &work, LatestBackupPolicy::PreferPointer).is_err());
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn single_backup_without_pointer_is_accepted() {
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-single-backup-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = work.join("backups").join("20260101-000000");
        std::fs::create_dir_all(&dir).unwrap();
        write_finished_backup(&dir);
        assert_eq!(
            latest_backup_dir(&work).ok().flatten().as_deref(),
            Some(dir.as_path())
        );
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn rejects_path_traversal_attempts() {
        assert!(!is_safe_db_name("../evil"));
        assert!(!is_safe_db_name("..\\evil"));
        assert!(!is_safe_db_name("a/b"));
        assert!(!is_safe_db_name("a\\b"));
    }

    #[test]
    fn rejects_leading_dash() {
        // mysqldump/mysql would otherwise read this as a flag, not a
        // positional database name, since it's appended as the last arg.
        assert!(!is_safe_db_name("-verbose"));
        assert!(!is_safe_db_name("--help"));
    }

    #[test]
    fn accepts_ordinary_database_names() {
        assert!(is_safe_db_name("wp_clone_test"));
        assert!(is_safe_db_name("blogdb"));
        // Legal names the old byte limit and ".." rule refused.
        assert!(is_safe_db_name("a..b"));
        assert!(is_safe_db_name("café"));
        assert!(is_safe_db_name(&"ж".repeat(64)), "64 characters, 128 bytes");
        assert!(!is_safe_db_name(&"ж".repeat(65)));
        assert!(is_safe_db_name("my db"));
    }

    #[test]
    fn latest_backup_pointer_outside_work_root_is_ignored() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let work = std::env::temp_dir().join(format!("xampp-toolbox-test-pointer-outside-{nanos}"));
        let inside = work.join("backups").join("20260101-000000");
        let outside =
            std::env::temp_dir().join(format!("xampp-toolbox-test-pointer-foreign-{nanos}"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        for dir in [&inside, &outside] {
            write_finished_backup(dir);
        }
        let pointer = LatestBackupPointer {
            path: outside.clone(),
            created_at: Utc::now(),
        };
        std::fs::create_dir_all(&work).unwrap();
        crate::safety_io::atomic_write(
            &work.join(LATEST_BACKUP_FILE),
            &serde_json::to_vec_pretty(&pointer).unwrap(),
        )
        .unwrap();
        assert_eq!(
            latest_backup_dir(&work).ok().flatten().as_deref(),
            Some(inside.as_path()),
            "foreign pointer should be ignored; unique in-work backup should win"
        );
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn is_safe_db_name_rejects_traversal_and_control_chars() {
        assert!(!is_safe_db_name(""));
        assert!(!is_safe_db_name("db\\evil"));
        assert!(!is_safe_db_name("db/evil"));
        assert!(!is_safe_db_name("-drop"));
        assert!(!is_safe_db_name("bad\x01name"));
        assert!(is_safe_db_name("review_fixture"));
    }

    #[test]
    fn write_latest_backup_pointer_rejects_outside_work_root() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let work = std::env::temp_dir().join(format!("xampp-toolbox-test-write-pointer-{nanos}"));
        let outside =
            std::env::temp_dir().join(format!("xampp-toolbox-test-write-foreign-{nanos}"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let err = write_latest_backup_pointer(&work, &outside).unwrap_err();
        assert!(err.to_string().contains("inside the work folder"), "{err}");
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn the_server_must_report_this_installs_own_data_folder() {
        let install = r"D:\xampp\mysql\data";
        assert!(same_datadir(r"D:\xampp\mysql\data\", install));
        assert!(
            same_datadir("d:/xampp/mysql/data/", install),
            "slash style and case"
        );
        assert!(same_datadir(r"D:\xampp\mysql\data", install));
        assert!(
            !same_datadir(r"E:\xampp-copy\mysql\data\", install),
            "a sibling install's"
        );
        assert!(!same_datadir(r"D:\xampp\mysql\data-old\", install));
        assert!(
            !same_datadir("", install),
            "an unreadable reply is never a match"
        );
        // The mysql client's batch output doubles every backslash.
        assert!(
            same_datadir(r"D:\\xampp\\mysql\\data\\", install),
            "escaped batch output"
        );
        assert!(
            same_datadir(r"C:\\xampp\\mysql\\data\\", "C:/xampp/mysql/data"),
            "the case seen on the VM"
        );
        assert!(
            !same_datadir(r"E:\\xampp-copy\\mysql\\data\\", install),
            "escaping doesn't make a sibling install match"
        );
    }

    #[test]
    fn each_export_is_sized_by_the_servers_figures_or_its_encoded_folder_never_zero() {
        let datadir =
            std::env::temp_dir().join(format!("xampp-export-names-{:016x}", rand::random::<u64>()));
        // MariaDB keeps `my-site` in `my@002dsite` and `my site` in `my@0020site`.
        std::fs::create_dir_all(datadir.join("my@002dsite")).unwrap();
        std::fs::write(datadir.join("my@002dsite/t.ibd"), vec![0u8; 300]).unwrap();
        std::fs::create_dir_all(datadir.join("my@0020site")).unwrap();
        std::fs::write(datadir.join("my@0020site/t.ibd"), vec![0u8; 100]).unwrap();
        std::fs::write(datadir.join("ibdata1"), vec![0u8; 600]).unwrap();
        assert_eq!(
            mariadb_folder_name("my-site").as_deref(),
            Some("my@002dsite")
        );
        assert_eq!(
            mariadb_folder_name("a.b c").as_deref(),
            Some("a@002eb@0020c")
        );
        assert_eq!(mariadb_folder_name("café"), None);

        // Without the server's figures: the encoded folder, doubled.
        assert_eq!(export_estimate(None, &datadir, "my-site"), 600);
        assert_eq!(export_estimate(None, &datadir, "my site"), 200);
        // A folder that can't be found: the whole data folder, not zero.
        assert_eq!(export_estimate(None, &datadir, "café"), 1000);
        assert_eq!(export_estimate(None, &datadir, "gone"), 1000);

        // With them: data plus indexes as the server reports, doubled for hex.
        let sizes = parse_database_sizes("café\t5000\nmy-site\t70\n").unwrap();
        assert_eq!(export_estimate(Some(&sizes), &datadir, "café"), 10_000);
        assert_eq!(export_estimate(Some(&sizes), &datadir, "MY-SITE"), 140);
        // A database with no tables isn't in the reply: its folder is used.
        assert_eq!(export_estimate(Some(&sizes), &datadir, "my site"), 200);
        assert!(parse_database_sizes("shop\tnot a number\n").is_none());
        assert!(DATABASE_SIZES_SQL.contains("DATA_LENGTH + INDEX_LENGTH"));
        std::fs::remove_dir_all(&datadir).unwrap();
    }

    #[test]
    fn a_database_is_exported_only_if_the_drive_still_has_room_for_it() {
        // Blob-heavy dumps can double: the estimate is twice the files.
        let datadir = std::env::temp_dir().join(format!(
            "xampp-export-estimate-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(datadir.join("shop")).unwrap();
        std::fs::write(datadir.join("shop/data.ibd"), vec![0u8; 1000]).unwrap();
        assert_eq!(export_estimate(None, &datadir, "shop"), 2000);
        std::fs::remove_dir_all(&datadir).unwrap();

        let estimate = 4 << 30;
        let needed = estimate + BACKUP_MARGIN;
        check_export_space(Some(needed), estimate, "shop").unwrap();
        let refused = check_export_space(Some(needed - 1), estimate, "shop")
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("not enough free space")
                && refused.contains("Exports made so far are kept"),
            "{refused}"
        );
        let unreadable = check_export_space(None, estimate, "shop")
            .unwrap_err()
            .to_string();
        assert!(unreadable.contains("can't be read"), "{unreadable}");
    }

    #[test]
    fn a_damaged_newest_manifest_is_reported_not_skipped_for_an_older_backup() {
        let work = std::env::temp_dir().join(format!(
            "xampp-latest-damaged-{:016x}",
            rand::random::<u64>()
        ));
        for (name, manifest) in [
            ("20260101-000000", EMPTY_MANIFEST),
            ("20260102-000000", "{ truncated"),
        ] {
            let dir = work.join("backups").join(name);
            std::fs::create_dir_all(dir.join("sql")).unwrap();
            std::fs::write(BackupManifest::path_in(&dir), manifest).unwrap();
        }
        let refused = latest_backup_dir(&work).unwrap_err().to_string();
        assert!(
            refused.contains("20260102-000000") && refused.contains("damaged backup manifest"),
            "{refused}"
        );
        // With the damaged one removed, the older complete backup is picked.
        std::fs::remove_dir_all(work.join("backups/20260102-000000")).unwrap();
        assert!(latest_backup_dir(&work).unwrap().is_some());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn the_manifest_says_the_backup_was_taken_while_the_server_ran() {
        let manifest = build_manifest(fake_install(), &base_opts(), vec![], None);
        assert!(
            manifest
                .notes
                .iter()
                .any(|n| n == HOT_BACKUP_NOTE && n.contains("not point-in-time consistent")),
            "{:?}",
            manifest.notes
        );
    }

    /// Pass 16 L1: with the work folder at a drive root, robocopy's
    /// `/COPY:DAT` copy of server.key took the root's "Users: Read".
    #[cfg(windows)]
    #[test]
    fn what_robocopy_copies_into_a_new_backup_is_private() {
        use crate::safety_io::tests::{assert_private, dacl_sddl, grant_users_read};
        let base =
            std::env::temp_dir().join(format!("xampp-backup-acl-{:016x}", rand::random::<u64>()));
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        grant_users_read(&work);
        let source = base.join("xampp");
        let key_dir = source.join("apache/conf/ssl.key");
        std::fs::create_dir_all(&key_dir).unwrap();
        std::fs::write(key_dir.join("server.key"), b"fake key").unwrap();

        let dir = new_backup_dir(&work).unwrap();
        assert!(dacl_sddl(&dir).starts_with("D:P"), "{}", dacl_sddl(&dir));
        let copy =
            crate::jobs::robocopy_mirror(&source, &dir.join("files"), &base.join("robocopy.log"))
                .unwrap();
        crate::jobs::require_robocopy_integrity(&copy, "test copy").unwrap();
        assert_private(&dir.join("files/apache/conf/ssl.key/server.key"));
        assert!(
            dacl_sddl(&work.join("backups")).contains(";;;BU)"),
            "only the backup itself is restricted, not the work folder"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
