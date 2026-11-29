//! Tablespace ID clashes: two `.ibd` files in `mysql\data` whose headers name
//! the same InnoDB tablespace. mariabackup stops on them ("Attempted to open
//! a previously opened tablespace"), so preparing can't rehearse. Seen on a
//! real install (2026-10-31) and reproduced on 10.4.32 test servers
//! (2026-11-01), which showed what each file needs:
//!
//! - A file with the ID the server records for its table is in use. Kept.
//! - A file the server has no table for (copied in from another install, or
//!   left by an interrupted ALTER) is never used. Moved to the work folder.
//! - A file recorded under another ID makes its table unusable ("doesn't
//!   exist in engine"), and InnoDB then marks the table corrupted in memory,
//!   so DISCARD only works after a restart with the file out of the folder.
//!   The file is then put back and IMPORT rewrites its ID. Without a `.cfg`,
//!   IMPORT also accepts a file from a different table and returns garbage,
//!   so CHECK TABLE decides, and a failed check is undone with DISCARD.
//!
//! Every file is copied to the work folder, and the copy verified, before
//! anything in the data folder changes.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

const REPAIRS_DIR: &str = "mariadb-tablespace-repairs";
/// In the work folder while a repair is changing the data folder: what was
/// taken out and how far it got, so a crash can be recovered.
pub const JOURNAL_FILE: &str = "mariadb-tablespace-repair.json";
/// Kept free on the work folder's drive on top of the copies.
const FREE_SPACE_MARGIN: u64 = 64 << 20;

/// `.ibd` files (relative to `mysql\data`) that name one tablespace ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clash {
    pub space_id: u32,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Keep,
    MoveOut,
    Reimport,
    /// Can't be repaired here safely (a partition, or a name that can't be read).
    Manual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedFile {
    /// Relative to `mysql\data`.
    pub file: String,
    pub space_id: u32,
    pub bytes: u64,
    /// `schema.table`, when the file name can be read as one.
    pub table: Option<String>,
    /// The ID the server records for that table, if it has one.
    pub server_space_id: Option<u32>,
    pub action: Action,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepairPlan {
    pub xampp_root: PathBuf,
    pub server: String,
    pub files: Vec<PlannedFile>,
    /// Re-importing needs one MariaDB restart.
    pub restart_needed: bool,
}

impl RepairPlan {
    pub fn has_work(&self) -> bool {
        self.files
            .iter()
            .any(|f| matches!(f.action, Action::MoveOut | Action::Reimport))
    }
}

pub struct RepairOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub root_password: Option<&'a str>,
    /// The install folder typed again to confirm (checked for a real install).
    pub typed_root: &'a str,
    pub allow_production_writes: bool,
    /// The files the person looked at; the repair refuses if they changed.
    pub expected: &'a [PlannedFile],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileOutcome {
    pub file: String,
    pub table: Option<String>,
    pub action: Action,
    pub done: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepairReport {
    /// The copies of every file, `plan.json` and `report.json`.
    pub backup_dir: PathBuf,
    pub restarted: bool,
    pub outcomes: Vec<FileOutcome>,
    /// Clashes still in the data folder afterwards.
    pub remaining: Vec<Clash>,
    pub finished_at: DateTime<Utc>,
}

/// The tablespace ID in an `.ibd` file's first page: bytes 34–37 of the page
/// header and 38–41 of the space header, big-endian. `None` if they differ, it's
/// 0 (a file that was never written) or the file can't be read; MariaDB keeps
/// running while it's read, as it does for mariabackup.
pub(crate) fn ibd_space_id(path: &Path) -> Option<u32> {
    use std::io::Read;
    let mut header = [0u8; 42];
    std::fs::File::open(path)
        .ok()?
        .read_exact(&mut header)
        .ok()?;
    space_id_from_header(&header)
}

pub(crate) fn space_id_from_header(header: &[u8; 42]) -> Option<u32> {
    let page = u32::from_be_bytes(header[34..38].try_into().ok()?);
    let space = u32::from_be_bytes(header[38..42].try_into().ok()?);
    (page == space && page != 0).then_some(page)
}

/// The IDs named by more than one file, from ID → files.
pub(crate) fn clashes_from(space_ids: BTreeMap<u32, Vec<String>>) -> Vec<Clash> {
    space_ids
        .into_iter()
        .filter(|(_, files)| files.len() > 1)
        .map(|(space_id, mut files)| {
            files.sort();
            Clash { space_id, files }
        })
        .collect()
}

/// Every clash in `data` (an install's `mysql\data`).
pub fn clashes(data: &Path) -> Vec<Clash> {
    let mut space_ids: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for entry in walkdir::WalkDir::new(data)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
    {
        if !entry
            .path()
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("ibd"))
        {
            continue;
        }
        if let (Some(id), Ok(rel)) = (ibd_space_id(entry.path()), entry.path().strip_prefix(data)) {
            space_ids
                .entry(id)
                .or_default()
                .push(rel.display().to_string());
        }
    }
    clashes_from(space_ids)
}

/// The check's finding for `clashes`, or `None` when there are none.
pub(crate) fn clashes_message(clashes: &[Clash]) -> Option<String> {
    if clashes.is_empty() {
        return None;
    }
    let groups: Vec<String> = clashes
        .iter()
        .map(|c| format!("{} (ID {})", c.files.join(" and "), c.space_id))
        .collect();
    Some(format!(
        "InnoDB files in mysql\\data share a tablespace ID, which stops the copy that preparing makes with mariabackup: {}. \
         Usually one file in each group was copied in from another install, and its table can't be opened now. \
         Repair the files from this page (or with `mariadb repair-tablespaces`): it asks the server which file it uses and fixes the others.",
        groups.join("; ")
    ))
}

/// What to do with each clashing file. Asks the running server which file it
/// uses for each table; reads only.
pub fn plan(xampp_root: Option<&Path>, password: Option<&str>) -> Result<RepairPlan> {
    plan_with_names(xampp_root, password).map(|(plan, _)| plan)
}

/// `plan`, with the names the server decoded for it (the repair imports
/// under those).
fn plan_with_names(
    xampp_root: Option<&Path>,
    password: Option<&str>,
) -> Result<(RepairPlan, ServerNames)> {
    let root = super::resolve_root(xampp_root)?;
    let data = root.join("mysql").join("data");
    let control = super::control::for_install(&root)?;
    if !control.running_state()? {
        return Err(MigrateError::GateBlocked(format!(
            "MariaDB ({}) isn't running. Start it and look again: the repair asks the server which files it uses.",
            control.describe()
        )));
    }
    let found = clashes(&data);
    let dictionary = if found.is_empty() {
        BTreeMap::new()
    } else {
        server_tablespaces(&root, password)?
    };
    let encoded: Vec<String> = found
        .iter()
        .flat_map(|c| c.files.iter().map(|f| encoded_name(f)))
        .collect();
    let names = server_decoded_names(&root, password, encoded.iter().map(String::as_str));
    let files = decide(&found, &dictionary, &names, |rel| {
        std::fs::metadata(data.join(rel))
            .map(|m| m.len())
            .unwrap_or(0)
    });
    let restart_needed = files.iter().any(|f| f.action == Action::Reimport);
    Ok((
        RepairPlan {
            xampp_root: root,
            server: control.describe(),
            files,
            restart_needed,
        },
        names,
    ))
}

/// Table name (lower case, as InnoDB writes it on Windows) → tablespace ID.
fn server_tablespaces(root: &Path, password: Option<&str>) -> Result<BTreeMap<String, u32>> {
    let out = super::switch::sql(
        root,
        "mysql.exe",
        password,
        &[
            "-N",
            "-B",
            "-e",
            "SELECT NAME, SPACE FROM information_schema.INNODB_SYS_TABLES",
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let (name, space) = line.split_once('\t')?;
            Some((name.trim().to_ascii_lowercase(), space.trim().parse().ok()?))
        })
        .collect())
}

/// An `.ibd` path relative to `mysql\data` as InnoDB names it (`schema/table`).
fn encoded_name(file: &str) -> String {
    file.strip_suffix(".ibd")
        .or_else(|| file.strip_suffix(".IBD"))
        .unwrap_or(file)
        .replace('\\', "/")
}

fn decide(
    clashes: &[Clash],
    dictionary: &BTreeMap<String, u32>,
    server: &ServerNames,
    bytes: impl Fn(&str) -> u64,
) -> Vec<PlannedFile> {
    let mut out = Vec::new();
    for clash in clashes {
        for file in &clash.files {
            let inner = encoded_name(file);
            let table = names_of(&inner, server).map(|(schema, table)| format!("{schema}.{table}"));
            let server_space_id = dictionary.get(&inner.to_ascii_lowercase()).copied();
            let shown = table.clone().unwrap_or_else(|| inner.clone());
            let (action, reason) = if inner.to_ascii_lowercase().contains("#p#") {
                (Action::Manual, format!("{shown} is part of a partitioned table, which this repair doesn't change. Repair it by hand."))
            } else {
                match server_space_id {
                    Some(id) if id == clash.space_id => (Action::Keep, format!("The server uses this file for {shown}. It stays as it is.")),
                    Some(id) if table.is_some() => (
                        Action::Reimport,
                        format!("The server expects ID {id} for {shown}, so the table can't be opened now. The file is imported again under that ID, then checked."),
                    ),
                    Some(_) => (Action::Manual, format!("The server expects another ID for {shown}, but its name can't be read safely. Repair it by hand.")),
                    None => (Action::MoveOut, "The server has no table for this file, so it isn't used. It's moved to the work folder.".into()),
                }
            };
            out.push(PlannedFile {
                file: file.clone(),
                space_id: clash.space_id,
                bytes: bytes(file),
                table,
                server_space_id,
                action,
                reason,
            });
        }
    }
    out
}

/// `schema/table` in MariaDB's file name encoding to SQL names: letters,
/// digits and `_` stand for themselves and `@hhhh` for any other character.
/// `None` for anything else, such as `#sql-` leftovers.
fn sql_names(encoded: &str) -> Option<(String, String)> {
    let decode = |part: &str| -> Option<String> {
        let mut out = String::new();
        let mut chars = part.chars();
        while let Some(c) = chars.next() {
            if c == '@' {
                let hex: String = chars.by_ref().take(4).collect();
                if hex.len() != 4 {
                    return None;
                }
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            } else if c.is_ascii_alphanumeric() || c == '_' {
                out.push(c);
            } else {
                return None;
            }
        }
        (!out.is_empty()).then_some(out)
    };
    let (schema, table) = encoded.split_once('/')?;
    Some((decode(schema)?, decode(table)?))
}

/// Names `sql_names` can't read, decoded by the server: `schema/table` in
/// file name encoding → SQL names. Keyed as `encoded_name` gives them.
type ServerNames = BTreeMap<String, (String, String)>;

/// `sql_names`, then the server's decoding.
fn names_of(encoded: &str, server: &ServerNames) -> Option<(String, String)> {
    sql_names(encoded).or_else(|| server.get(encoded).cloned())
}

/// Accented letters are written as `@` and two characters (`café` is
/// `caf@0p`, `straße` is `stra@1je`), from a table only the server has, so
/// it decodes them: `CONVERT(_filename'…' USING utf8mb4)`. A name is kept
/// only if it encodes back to exactly the same text, so a sequence the
/// server doesn't know (it returns `?`) is never read as a name. Only the
/// encoding's own characters go into the query; `#sql-` leftovers and
/// partitions stay unread. A name the server can't decode stays unread too.
fn server_decoded_names<'a>(
    root: &Path,
    password: Option<&str>,
    encoded: impl IntoIterator<Item = &'a str>,
) -> ServerNames {
    let mut out = ServerNames::new();
    for name in encoded {
        if sql_names(name).is_some() || out.contains_key(name) {
            continue;
        }
        if !server_decodable(name) {
            continue;
        }
        let Some((schema, table)) = name.split_once('/') else {
            continue;
        };
        let part = |p: &str| {
            format!(
                "HEX(CONVERT(_filename'{p}' USING utf8mb4)), \
                 CAST(CONVERT(CONVERT(_filename'{p}' USING utf8mb4) USING filename) AS BINARY) = BINARY '{p}'"
            )
        };
        let query = format!("SELECT {}, {}", part(schema), part(table));
        let Ok(listed) =
            super::switch::sql(root, "mysql.exe", password, &["-N", "-B", "-e", &query])
        else {
            continue;
        };
        if let Some(names) = parse_server_names(&listed) {
            out.insert(name.to_owned(), names);
        }
    }
    out
}

/// One `HEX(schema) round-trips HEX(table) round-trips` row; `None` unless
/// both decode to non-empty UTF-8 and both round-trip.
fn parse_server_names(listed: &str) -> Option<(String, String)> {
    let fields: Vec<&str> = listed.trim().split('\t').map(str::trim).collect();
    let [schema, schema_ok, table, table_ok] = fields.as_slice() else {
        return None;
    };
    let decode = |hex_text: &str| {
        String::from_utf8(hex::decode(hex_text).ok()?)
            .ok()
            .filter(|s| !s.is_empty())
    };
    (*schema_ok == "1" && *table_ok == "1")
        .then(|| Some((decode(schema)?, decode(table)?)))
        .flatten()
}

/// The SQL for an `.ibd` file's table, from the file name itself: the
/// `schema.table` shown to the person can't be split back when either name
/// contains a dot (`@002e`), and the wrong split would DISCARD another table.
fn quoted_table_of(file: &str, server: &ServerNames) -> Option<String> {
    let (schema, name) = names_of(&encoded_name(file), server)?;
    Some(quote_table(&schema, &name))
}

fn quote_table(schema: &str, name: &str) -> String {
    format!(
        "`{}`.`{}`",
        schema.replace('`', "``"),
        name.replace('`', "``")
    )
}

/// Whether `server_decoded_names` would send this `schema/table` name to the
/// server: only the encoding's own characters. `#sql-` leftovers and
/// partitions never are, so they can never be read.
fn server_decodable(encoded: &str) -> bool {
    let safe = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '@')
    };
    encoded
        .split_once('/')
        .is_some_and(|(schema, table)| safe(schema) && safe(table))
}

/// The files that leave the data folder for `f`: its `.ibd`, and for an
/// unused file its table's `.frm` too (unless a MyISAM or Aria table owns it).
fn files_of(f: &PlannedFile, data: &Path) -> Vec<String> {
    let mut files = vec![f.file.clone()];
    if f.action == Action::MoveOut {
        let stem = &f.file[..f.file.len() - ".ibd".len()];
        let other_engine = ["MYD", "MAD"]
            .iter()
            .any(|ext| data.join(format!("{stem}.{ext}")).exists());
        let frm = format!("{stem}.frm");
        if !other_engine && data.join(&frm).is_file() {
            files.push(frm);
        }
    }
    files
}

fn copy_verified(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = to.with_extension(format!("restore-{:016x}.tmp", rand::random::<u64>()));
    crate::component_swap::copy_with_retry(
        from,
        &temporary,
        crate::component_swap::FILE_LOCK_TIMEOUT,
    )?;
    if crate::hash::sha256_file(from)? != crate::hash::sha256_file(&temporary)? {
        let _ = std::fs::remove_file(&temporary);
        return Err(MigrateError::GateBlocked(format!(
            "the copy of {} doesn't match the original; nothing was changed",
            from.display()
        )));
    }
    // Publish only a complete verified copy. A crash cannot leave a partial
    // destination that the next recovery would mistake for the original.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&temporary)?
        .sync_all()?;
    crate::safety_io::replace_with_retry(&temporary, to)?;
    Ok(())
}

/// How far a repair got. Saved before each change to the data folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairStep {
    /// Copies made and verified; MariaDB may be stopping, files may be leaving.
    Copied,
    /// Every file is out of the data folder; MariaDB not started yet.
    FilesOut,
    /// MariaDB runs without the files; re-imports may be under way.
    Restarted,
    Complete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepairJournal {
    pub xampp_root: PathBuf,
    pub backup_dir: PathBuf,
    /// (file in the data folder, its verified copy).
    pub taken: Vec<(PathBuf, PathBuf)>,
    pub restart_needed: bool,
    pub step: RepairStep,
    pub updated_at: DateTime<Utc>,
    /// Re-imports started but not confirmed finished or cleanly undone (a
    /// crash after DISCARD, or an undo that failed): the table may be
    /// discarded with its data only in the copy. Recovery retries them.
    #[serde(default)]
    pub pending_reimports: Vec<String>,
    /// The SQL names each pending re-import ran under (file → schema,
    /// table), so recovery uses exactly those and doesn't ask the server to
    /// decode them again. Journals from before 2.0.17 don't have it.
    #[serde(default)]
    pub pending_names: BTreeMap<String, (String, String)>,
}

impl RepairJournal {
    fn set(&mut self, work: &Path, step: RepairStep) -> Result<()> {
        self.step = step;
        self.updated_at = Utc::now();
        crate::component_swap::save_journal(&work.join(JOURNAL_FILE), self)
    }
}

/// Missing is `None`; present but unreadable is an error.
pub fn load_journal(work: &Path) -> Result<Option<RepairJournal>> {
    match std::fs::read(work.join(JOURNAL_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "the tablespace repair journal ({JOURNAL_FILE}) is unreadable; preserve it and the copies under {REPAIRS_DIR} before changing MariaDB"
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// A repair that didn't finish, for the status and launch prompt.
pub fn open_repair(work: &Path) -> Result<Option<RepairJournal>> {
    Ok(load_journal(work)?.filter(|j| j.step != RepairStep::Complete))
}

/// Puts back every file taken out of the data folder (after a failure).
/// The files that couldn't be put back, with why.
fn put_back(taken: &[(PathBuf, PathBuf)]) -> Vec<String> {
    let mut failed = Vec::new();
    for (original, copy) in taken {
        if original.exists() {
            match (
                crate::hash::sha256_file(original),
                crate::hash::sha256_file(copy),
            ) {
                (Ok(a), Ok(b)) if a == b => {}
                _ => failed.push(format!(
                    "{} differs from its backup; preserve both files for manual recovery",
                    original.display()
                )),
            }
            continue;
        }
        if let Err(e) = copy_verified(copy, original) {
            failed.push(format!("{} ({e})", original.display()));
        }
    }
    failed
}

fn put_back_note(failed: &[String], copies: &Path) -> String {
    if failed.is_empty() {
        "everything was put back".into()
    } else {
        format!(
            "these files could NOT be put back: {}. Copy them back by hand from {} before starting MariaDB",
            failed.join(", "),
            copies.display()
        )
    }
}

fn progress(message: &str) {
    crate::jobs::report_progress(message);
}

/// Repairs the clashing files the person looked at (`options.expected`).
/// On a real install this needs the production opt-in and administrator
/// rights when MariaDB has to restart, as for the switch.
pub fn repair(options: &RepairOptions) -> Result<RepairReport> {
    let root = super::resolve_root(options.xampp_root)?;
    let work = std::path::absolute(options.work_root)?;
    crate::safety_io::separate(&root, &work)?;
    crate::safety_io::require_supported_paths(&root, &work)?;
    let _production = crate::safety_io::operation_lock(&root)?;
    // Both locks first (the component contract): checks made before holding
    // the work folder's lock could be overtaken by another process's change.
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        &work,
        "repair MariaDB's tablespaces",
    )?;
    crate::component_swap::ensure_no_other_update(
        &work,
        crate::component_swap::Component::TablespaceRepair,
    )?;
    if let Some(open) = open_repair(&work)? {
        return Err(MigrateError::GateBlocked(format!(
            "an earlier tablespace repair stopped part-way ({:?}); recover it first (it puts back what it took out). Copies are in {}",
            open.step,
            open.backup_dir.display()
        )));
    }
    crate::component_swap::ensure_no_full_upgrade_open_for(
        &work,
        "repairing MariaDB's tablespaces",
    )?;
    crate::install_registry::claim(&root, &work, crate::install_registry::Scope::Upgrade)?;
    if super::switch::load_journal(&work)?.is_some_and(|j| j.is_open()) {
        return Err(MigrateError::GateBlocked(
            "a MariaDB update is still open; finish it or roll it back first".into(),
        ));
    }

    progress("Checking the files again");
    let (plan, names) = plan_with_names(Some(&root), options.root_password)?;
    if plan.files != options.expected {
        return Err(MigrateError::GateBlocked("The files or the server changed since you looked. Look at the files again, then repair.".into()));
    }
    if !plan.has_work() {
        return Err(MigrateError::GateBlocked(
            "There's nothing this repair can change here.".into(),
        ));
    }
    let control = super::switch::db_control(
        &root,
        options.typed_root,
        options.allow_production_writes,
        options.root_password,
    )?;
    let data = root.join("mysql").join("data");
    let chosen: Vec<&PlannedFile> = plan
        .files
        .iter()
        .filter(|f| matches!(f.action, Action::MoveOut | Action::Reimport))
        .collect();
    let needed: u64 = chosen
        .iter()
        .flat_map(|f| files_of(f, &data))
        .map(|rel| {
            std::fs::metadata(data.join(rel))
                .map(|m| m.len())
                .unwrap_or(0)
        })
        .sum();
    std::fs::create_dir_all(&work)?;
    if let Some(free) = crate::disk::free_space(&work) {
        if free < needed + FREE_SPACE_MARGIN {
            return Err(MigrateError::GateBlocked(format!(
                "the work folder's drive needs {needed} bytes free for the copies; {free} are free"
            )));
        }
    }

    // 1. Copies, verified, before anything in the data folder changes.
    let backup_dir = work
        .join(REPAIRS_DIR)
        .join(Utc::now().format("%Y%m%d-%H%M%S").to_string());
    progress("Copying the files to the work folder");
    crate::safety_io::create_private_dir(&backup_dir, "the tablespace repair's copy folder")?;
    let mut taken = Vec::new();
    for f in &chosen {
        for rel in files_of(f, &data) {
            let copy = backup_dir.join("files").join(&rel);
            copy_verified(&data.join(&rel), &copy)?;
            taken.push((data.join(&rel), copy));
        }
    }
    crate::safety_io::atomic_write(
        &backup_dir.join("plan.json"),
        &serde_json::to_vec_pretty(&plan)?,
    )?;
    // Journaled before anything in the data folder changes or MariaDB stops.
    let mut journal = RepairJournal {
        xampp_root: root.clone(),
        backup_dir: backup_dir.clone(),
        taken: taken.clone(),
        restart_needed: plan.restart_needed,
        step: RepairStep::Copied,
        updated_at: Utc::now(),
        pending_reimports: Vec::new(),
        pending_names: BTreeMap::new(),
    };
    crate::component_swap::archive_history(&work, &work.join(JOURNAL_FILE))?;
    journal.set(&work, RepairStep::Copied)?;

    // 2. Out of the data folder. Re-importing needs a restart without the
    // files, which also clears InnoDB's in-memory "corrupted" mark.
    let copies = backup_dir.join("files");
    let result = crate::jobs::uncancellable(|| {
        move_out_and_restart(&work, &mut journal, control.as_ref(), &copies)
    });
    if let Err(e) = result {
        // Nothing changed for good when every file is back and MariaDB runs:
        // the record is closed. Otherwise it stays open for `recover`.
        if journal.taken.iter().all(|(original, copy)| {
            matches!((crate::hash::sha256_file(original), crate::hash::sha256_file(copy)), (Ok(a), Ok(b)) if a == b)
        }) && matches!(control.running_state(), Ok(true)) {
            let _ = journal.set(&work, RepairStep::Complete);
        }
        return Err(e);
    }

    // 3. Re-imports, each journaled while under way.
    let mut outcomes = Vec::new();
    for f in &chosen {
        let outcome = match f.action {
            Action::Reimport => match names_of(&encoded_name(&f.file), &names) {
                Some((schema, table)) => {
                    let sql_table = quote_table(&schema, &table);
                    progress(&format!("Importing {} again", f.table.as_deref().unwrap_or(&f.file)));
                    journal.pending_reimports.push(f.file.clone());
                    // Recovery re-imports under these names, not a second
                    // decode that could fail where this one worked.
                    journal.pending_names.insert(f.file.clone(), (schema, table));
                    journal.set(&work, RepairStep::Restarted)?;
                    let (done, detail, resolved) = reimport(&root, options.root_password, &sql_table, &data.join(&f.file), &backup_dir.join("files").join(&f.file));
                    if resolved {
                        journal.pending_reimports.retain(|p| p != &f.file);
                        journal.pending_names.remove(&f.file);
                        journal.set(&work, RepairStep::Restarted)?;
                    }
                    (done, detail)
                }
                // `decide` only plans a re-import for a readable name.
                None => (false, format!("{}'s table name can't be read safely, so it wasn't imported. The original file is kept at {}.", f.file, backup_dir.join("files").join(&f.file).display())),
            },
            _ => (true, format!("Moved to {}.", backup_dir.join("files").join(&f.file).display())),
        };
        outcomes.push(FileOutcome {
            file: f.file.clone(),
            table: f.table.clone(),
            action: f.action,
            done: outcome.0,
            detail: outcome.1,
        });
    }

    progress("Checking the data folder again");
    let report = RepairReport {
        restarted: plan.restart_needed,
        outcomes,
        remaining: clashes(&data),
        finished_at: Utc::now(),
        backup_dir: backup_dir.clone(),
    };
    crate::safety_io::atomic_write(
        &backup_dir.join("report.json"),
        &serde_json::to_vec_pretty(&report)?,
    )?;
    // A re-import can take the server down (IMPORT of a mismatched file), and
    // an undo can fail: then the repair stays open for `recover`.
    let running = control.running_state();
    if !journal.pending_reimports.is_empty() || !matches!(running, Ok(true)) {
        return Err(MigrateError::GateBlocked(format!(
            "the repair didn't finish cleanly: {}{}. It stays open; run recover (MariaDB → tablespace recovery) to \
             retry. Copies of every file are in {}; see {}",
            match running {
                Ok(true) => "MariaDB is running".to_string(),
                Ok(false) => "MariaDB stopped during the re-imports".to_string(),
                Err(e) => format!("whether MariaDB runs can't be told ({e})"),
            },
            if journal.pending_reimports.is_empty() {
                String::new()
            } else {
                format!("; these re-imports weren't finished or undone: {}", journal.pending_reimports.join(", "))
            },
            copies.display(),
            backup_dir.join("report.json").display()
        )));
    }
    journal.set(&work, RepairStep::Complete)?;
    Ok(report)
}

/// Step 2 of the repair: stop (if a restart is needed), take the files out,
/// start. Every failure puts the files back and says what state it left.
fn move_out_and_restart(
    work: &Path,
    journal: &mut RepairJournal,
    control: &dyn super::control::DbControl,
    copies: &Path,
) -> Result<()> {
    let restart = journal.restart_needed;
    if restart {
        progress("Stopping MariaDB");
        if let Err(e) = control.stop() {
            // "Couldn't tell" isn't "running".
            let running = matches!(control.running_state(), Ok(true)) || control.start().is_ok();
            return Err(MigrateError::GateBlocked(format!(
                "MariaDB couldn't be stopped for the repair ({e}); no file was moved{}",
                if running {
                    " and MariaDB is running"
                } else {
                    "; MariaDB may be stopped: start it from the XAMPP Control Panel or `sc start`"
                }
            )));
        }
    }
    let taken = journal.taken.clone();
    for (original, _) in &taken {
        if let Err(e) = crate::component_swap::remove_file_with_retry(
            original,
            crate::component_swap::FILE_LOCK_TIMEOUT,
        ) {
            let failed = put_back(&taken);
            let running = !restart || (failed.is_empty() && control.start().is_ok());
            return Err(MigrateError::GateBlocked(format!(
                "{} couldn't be moved ({e}); {}{}",
                original.display(),
                put_back_note(&failed, copies),
                if running {
                    ""
                } else {
                    ". MariaDB is stopped: start it from the XAMPP Control Panel or `sc start` once the files are back"
                }
            )));
        }
    }
    if let Err(e) = journal.set(work, RepairStep::FilesOut) {
        // The record still says Copied, so a later recovery would treat the
        // files as still in place: put them back now and restart.
        let failed = put_back(&taken);
        let running = !restart || (failed.is_empty() && control.start().is_ok());
        return Err(MigrateError::GateBlocked(format!(
            "the repair record couldn't be updated ({e}); {}{}",
            put_back_note(&failed, copies),
            if running {
                " and MariaDB is running"
            } else {
                ". MariaDB is stopped: start it from the XAMPP Control Panel or `sc start` once the files are back"
            }
        )));
    }
    if restart {
        progress("Starting MariaDB");
        if let Err(e) = control.start() {
            let failed = put_back(&taken);
            let started_again = failed.is_empty() && control.start().is_ok();
            return Err(MigrateError::GateBlocked(format!(
                "MariaDB didn't start without the files ({e}); {}{}.",
                put_back_note(&failed, copies),
                if started_again {
                    " and MariaDB is running again"
                } else {
                    "; start MariaDB yourself"
                }
            )));
        }
    }
    journal.set(work, RepairStep::Restarted)
}

#[derive(Debug, Clone, Serialize)]
pub struct RecoverReport {
    pub put_back: Vec<PathBuf>,
    pub backup_dir: PathBuf,
    pub message: String,
}

/// After a tablespace repair stopped part-way (a crash, or a failure that
/// couldn't undo itself): before MariaDB ran without the files, puts every
/// file back and starts it; after, only makes sure it runs, since re-imports
/// may have used the files. Closes the record either way.
pub fn recover(
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
    root_password: Option<&str>,
) -> Result<RecoverReport> {
    let root = super::resolve_root(xampp_root)?;
    let work = std::path::absolute(work_root)?;
    crate::safety_io::separate(&root, &work)?;
    let _production = crate::safety_io::operation_lock(&root)?;
    let _work = crate::safety_io::operation_lock(&work)?;
    let mut journal = open_repair(&work)?.ok_or_else(|| {
        MigrateError::GateBlocked("there's no interrupted tablespace repair to recover".into())
    })?;
    if crate::safety_io::normalized(&journal.xampp_root)? != crate::safety_io::normalized(&root)? {
        return Err(MigrateError::GateBlocked(format!(
            "the interrupted tablespace repair is for {}, not {}",
            journal.xampp_root.display(),
            root.display()
        )));
    }
    let control =
        super::switch::db_control(&root, typed_root, allow_production_writes, root_password)?;
    let data = root.join("mysql").join("data");
    let copies = journal.backup_dir.join("files");
    // Only asked once MariaDB is started (in `recover_with`), so the server
    // can decode a name the journal doesn't record.
    let decode = |encoded: &str| server_decoded_names(&root, root_password, [encoded]);
    let tables = PendingTables::new(journal.pending_names.clone(), &decode);
    // On standard input: the statement names a table, possibly an accented
    // one, and a command line would hand it over in the ANSI code page.
    let check = |statement: &str| {
        super::switch::sql_stdin(
            &root,
            "mysql.exe",
            root_password,
            &["-N", "-B"],
            &format!(
                "{statement};
"
            ),
        )
    };
    let import = |file: &str, table: &str| {
        reimport(
            &root,
            root_password,
            table,
            &data.join(file),
            &copies.join(file),
        )
    };
    let probe = |file: &str| tables.probe(file, &check);
    let retry = |file: &str| tables.retry(file, &copies, &import);
    crate::jobs::uncancellable(|| {
        recover_with(&work, &mut journal, control.as_ref(), &probe, &retry)
    })
}

/// Each interrupted re-import's table, decided once per recovery and used by
/// both the check and the retry. A server lookup that failed for the check
/// and worked for the retry would let the retry DISCARD a table the check
/// never saw, deleting writes made to it since the import.
struct PendingTables<'a> {
    /// Names the repair recorded (`RepairJournal::pending_names`).
    recorded: BTreeMap<String, (String, String)>,
    decode: &'a dyn Fn(&str) -> ServerNames,
    decided: std::cell::RefCell<BTreeMap<String, Option<String>>>,
}

impl<'a> PendingTables<'a> {
    fn new(
        recorded: BTreeMap<String, (String, String)>,
        decode: &'a dyn Fn(&str) -> ServerNames,
    ) -> Self {
        Self {
            recorded,
            decode,
            decided: Default::default(),
        }
    }

    /// The quoted SQL table: the recorded name, else read from the file
    /// name (by the server when it has to be). The first answer sticks.
    fn table(&self, file: &str) -> Option<String> {
        if let Some(decided) = self.decided.borrow().get(file) {
            return decided.clone();
        }
        let table = match self.recorded.get(file) {
            Some((schema, name)) => Some(quote_table(schema, name)),
            None => quoted_table_of(file, &(self.decode)(&encoded_name(file))),
        };
        self.decided
            .borrow_mut()
            .insert(file.to_owned(), table.clone());
        table
    }

    /// `check` runs a statement. A name only the server can decode, which it
    /// didn't, is unknown: the table may hold newer writes. Only a name that
    /// can never be read (a `#sql-` leftover, a partition) is unusable, and
    /// `retry` then says to import it by hand.
    fn probe(&self, file: &str, check: &dyn Fn(&str) -> Result<String>) -> TableState {
        match self.table(file) {
            Some(table) => table_state(check(&format!("CHECK TABLE {table}"))),
            None if server_decodable(&encoded_name(file)) => TableState::Unknown(
                "its table name needs MariaDB to decode it, and MariaDB didn't. If this keeps happening, \
                 import it by hand from the copy"
                    .into(),
            ),
            None => TableState::Unusable,
        }
    }

    /// `import(file, quoted table)` re-imports it.
    fn retry(
        &self,
        file: &str,
        copies: &Path,
        import: &dyn Fn(&str, &str) -> (bool, String, bool),
    ) -> (bool, String, bool) {
        match self.table(file) {
            Some(table) => import(file, &table),
            None => (
                false,
                format!(
                    "{file}'s table name can't be read safely; import it by hand from {}",
                    copies.join(file).display()
                ),
                false,
            ),
        }
    }
}

/// What an interrupted re-import's table is like now, before anything is
/// retried.
#[derive(Debug)]
enum TableState {
    /// CHECK TABLE passes: the import had finished; sites may have written
    /// to it since.
    Usable,
    /// Discarded or failing CHECK TABLE: nothing usable to lose.
    Unusable,
    /// Couldn't be told; a retry (which starts with DISCARD) might delete
    /// good data.
    Unknown(String),
}

/// Reads a `CHECK TABLE` run. A discarded tablespace is refused with an
/// error by some versions, and reported in the result by others.
fn table_state(checked: Result<String>) -> TableState {
    match checked {
        Ok(out) if check_passed(&out) => TableState::Usable,
        Ok(_) => TableState::Unusable,
        Err(e) if e.to_string().to_ascii_lowercase().contains("discarded") => TableState::Unusable,
        Err(e) => TableState::Unknown(e.to_string()),
    }
}

/// `probe` says whether an interrupted re-import's table is already usable;
/// `retry` re-imports one interrupted file: (done, what happened, resolved).
fn recover_with(
    work: &Path,
    journal: &mut RepairJournal,
    control: &dyn super::control::DbControl,
    probe: &dyn Fn(&str) -> TableState,
    retry: &dyn Fn(&str) -> (bool, String, bool),
) -> Result<RecoverReport> {
    let copies = journal.backup_dir.join("files");
    let mut put_back_files = Vec::new();
    if journal.step < RepairStep::Restarted {
        let missing: Vec<PathBuf> = journal
            .taken
            .iter()
            .filter(|(o, _)| !o.exists())
            .map(|(o, _)| o.clone())
            .collect();
        if !missing.is_empty() && control.running_state()? {
            // A re-import file only goes back with MariaDB stopped.
            progress("Stopping MariaDB");
            control.stop()?;
        }
        let failed = put_back(&journal.taken);
        if !failed.is_empty() {
            return Err(MigrateError::GateBlocked(format!(
                "tablespace recovery: {}",
                put_back_note(&failed, &copies)
            )));
        }
        put_back_files = missing;
    }
    if !control.running_state()? {
        progress("Starting MariaDB");
        control.start()?;
    }
    let after_restart = journal.step >= RepairStep::Restarted;
    // A re-import cut short (after DISCARD, before IMPORT) left its table
    // discarded with the data only in the copy: finish it, or stay open.
    // One that had finished before its record was updated is left alone:
    // retrying starts with DISCARD, which deletes the live file and any
    // writes made to it since.
    let mut retried = Vec::new();
    if after_restart {
        for file in journal.pending_reimports.clone() {
            progress(&format!("Checking the interrupted re-import of {file}"));
            let (detail, resolved) = match probe(&file) {
                TableState::Usable => (
                    "it had already been imported (CHECK TABLE reports OK), so it was left as it is".to_string(),
                    true,
                ),
                TableState::Unknown(why) => (
                    format!(
                        "whether it had already been imported can't be told ({why}), so nothing was changed; \
                         retrying could delete data written to it since"
                    ),
                    false,
                ),
                TableState::Unusable => {
                    progress(&format!("Finishing the interrupted re-import of {file}"));
                    let (_, detail, resolved) = retry(&file);
                    (detail, resolved)
                }
            };
            if resolved {
                journal.pending_reimports.retain(|p| p != &file);
                journal.pending_names.remove(&file);
                journal.set(work, RepairStep::Restarted)?;
            }
            retried.push(format!("{file}: {detail}"));
        }
        if !journal.pending_reimports.is_empty() {
            return Err(MigrateError::GateBlocked(format!(
                "MariaDB is running, but these re-imports still aren't finished or undone: {}. The repair stays open; \
                 the original files are in {}. Retry recover, or import them by hand",
                retried.join(" | "),
                copies.display()
            )));
        }
    }
    journal.set(work, RepairStep::Complete)?;
    Ok(RecoverReport {
        message: if after_restart {
            format!(
                "MariaDB is running. The repair had already restarted it without the files, so they weren't put back; \
                 copies of every file are in {}. Look at the files again to see what's left{}",
                copies.display(),
                if retried.is_empty() { String::new() } else { format!(". Interrupted re-imports: {}", retried.join(" | ")) }
            )
        } else {
            format!(
                "{} put back and MariaDB is running; the data folder is as it was before the repair",
                crate::plural(put_back_files.len(), "file")
            )
        },
        put_back: put_back_files,
        backup_dir: journal.backup_dir.clone(),
    })
}

/// DISCARD, the file back in place, IMPORT, CHECK TABLE. A failed import or
/// check is undone with DISCARD, so the table is left as unusable as before
/// rather than holding wrong data. (done, what happened, resolved): not
/// resolved when an undo failed, so the table's state is unknown.
/// A retry after a crash between DISCARD and IMPORT finds DISCARD refused
/// and the file gone (DISCARD deletes it); it carries on from there.
/// `t` is the quoted SQL table (`quoted_table_of`).
fn reimport(
    root: &Path,
    password: Option<&str>,
    t: &str,
    target: &Path,
    copy: &Path,
) -> (bool, String, bool) {
    // The statements name the table, so they go on standard input, not `-e`.
    let sql = |statement: &str| {
        super::switch::sql_stdin(
            root,
            "mysql.exe",
            password,
            &["-N", "-B"],
            &format!(
                "SET SESSION foreign_key_checks = 0;
{statement};
"
            ),
        )
    };
    let kept = format!("The original file is kept at {}.", copy.display());
    if let Err(e) = sql(&format!("ALTER TABLE {t} DISCARD TABLESPACE")) {
        if target.exists() {
            return (
                false,
                format!("The server wouldn't release the table: {e}. {kept}"),
                true,
            );
        }
    }
    if let Err(e) = crate::component_swap::copy_with_retry(
        copy,
        target,
        crate::component_swap::FILE_LOCK_TIMEOUT,
    ) {
        return (false, format!("The file couldn't be put back ({e}). The table is empty and unusable, as before. {kept}"), true);
    }
    let checked = sql(&format!("ALTER TABLE {t} IMPORT TABLESPACE"))
        .and_then(|_| sql(&format!("CHECK TABLE {t}")));
    match checked {
        Ok(out) if check_passed(&out) => (
            true,
            "Imported under the server's ID; CHECK TABLE reports OK.".into(),
            true,
        ),
        failed => {
            let why = match failed {
                Ok(out) => format!(
                    "CHECK TABLE reports: {}",
                    out.lines().map(str::trim).collect::<Vec<_>>().join(" | ")
                ),
                Err(e) => e.to_string(),
            };
            let undo = sql(&format!("ALTER TABLE {t} DISCARD TABLESPACE"));
            let removed = match crate::component_swap::remove_file_with_retry(
                target,
                crate::component_swap::FILE_LOCK_TIMEOUT,
            ) {
                Err(e) if target.exists() => Err(e),
                _ => Ok(()),
            };
            match (undo, removed) {
                (Ok(_), Ok(())) => (false, format!("The file doesn't match the table ({why}), so it was taken out again. The table is empty and unusable, as before. {kept}"), true),
                (undo, removed) => (false, format!(
                    "The file doesn't match the table ({why}), and taking it out again failed ({}{}). The table may hold the wrong data. {kept}",
                    undo.err().map(|e| e.to_string()).unwrap_or_default(),
                    removed.err().map(|e| format!(" {e}")).unwrap_or_default()
                ), false),
            }
        }
    }
}

/// `CHECK TABLE` output (`-N -B`): a `status OK` row and no `error` row.
fn check_passed(out: &str) -> bool {
    let rows: Vec<Vec<&str>> = out
        .lines()
        .map(|l| l.split('\t').map(str::trim).collect())
        .collect();
    let field =
        |row: &Vec<&str>, i: usize| row.get(i).copied().unwrap_or_default().to_ascii_lowercase();
    rows.iter()
        .any(|r| field(r, 2) == "status" && field(r, 3) == "ok")
        && !rows.iter().any(|r| field(r, 2) == "error")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeDb {
        running: std::cell::Cell<bool>,
        fail_start: std::cell::Cell<u32>,
        events: std::cell::RefCell<Vec<&'static str>>,
    }
    impl super::super::control::DbControl for FakeDb {
        fn start(&self) -> Result<()> {
            self.events.borrow_mut().push("start");
            if self.fail_start.get() > 0 {
                self.fail_start.set(self.fail_start.get() - 1);
                return Err(MigrateError::Other("start refused".into()));
            }
            self.running.set(true);
            Ok(())
        }
        fn stop(&self) -> Result<()> {
            self.events.borrow_mut().push("stop");
            self.running.set(false);
            Ok(())
        }
        fn is_running(&self) -> bool {
            self.running.get()
        }
        fn describe(&self) -> String {
            "fake".into()
        }
    }

    fn repair_fixture() -> (PathBuf, RepairJournal, FakeDb) {
        let base = std::env::temp_dir().join(format!(
            "xampp-tablespace-journal-{:016x}",
            rand::random::<u64>()
        ));
        let data = base.join("data/shop");
        let copies = base.join("work/repairs/files/shop");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&copies).unwrap();
        std::fs::write(data.join("orders.ibd"), b"ibd bytes").unwrap();
        std::fs::write(copies.join("orders.ibd"), b"ibd bytes").unwrap();
        let journal = RepairJournal {
            xampp_root: base.join("xampp"),
            backup_dir: base.join("work/repairs"),
            taken: vec![(data.join("orders.ibd"), copies.join("orders.ibd"))],
            restart_needed: true,
            step: RepairStep::Copied,
            updated_at: Utc::now(),
            pending_reimports: Vec::new(),
            pending_names: BTreeMap::new(),
        };
        (
            base,
            journal,
            FakeDb {
                running: true.into(),
                fail_start: 0.into(),
                events: Default::default(),
            },
        )
    }

    fn no_retry(_: &str) -> (bool, String, bool) {
        panic!("no re-import is pending in this test")
    }

    fn discarded(_: &str) -> TableState {
        TableState::Unusable
    }

    fn must_not_retry(file: &str) -> (bool, String, bool) {
        panic!("{file} was retried: DISCARD would delete the live file")
    }

    #[test]
    fn a_reimport_that_had_finished_is_never_discarded_again() {
        let (base, mut journal, db) = repair_fixture();
        let work = base.join("work");
        let live = journal.taken[0].0.clone();
        // IMPORT and CHECK succeeded, the record update after them didn't,
        // and a site has written to the table since.
        journal.pending_reimports = vec!["shop/orders.ibd".into()];
        journal.set(&work, RepairStep::Restarted).unwrap();
        std::fs::write(&live, b"ibd bytes + a newer row").unwrap();

        // Can't tell: nothing is changed and the repair stays open.
        let unknown = |_: &str| TableState::Unknown("Can't connect".into());
        let error = recover_with(&work, &mut journal, &db, &unknown, &must_not_retry)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("can't be told") && error.contains("shop/orders.ibd"),
            "{error}"
        );
        assert!(open_repair(&work).unwrap().is_some());

        // Already usable: closed without touching it.
        let usable = |file: &str| {
            assert_eq!(file, "shop/orders.ibd");
            TableState::Usable
        };
        let report = recover_with(&work, &mut journal, &db, &usable, &must_not_retry).unwrap();
        assert!(
            report.message.contains("already been imported"),
            "{}",
            report.message
        );
        assert_eq!(std::fs::read(&live).unwrap(), b"ibd bytes + a newer row");
        assert!(open_repair(&work).unwrap().is_none());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_name_lookup_that_fails_once_never_lets_recovery_discard_the_table() {
        let (base, mut journal, db) = repair_fixture();
        let work = base.join("work");
        let copies = base.join("work/repairs/files");
        let live = journal.taken[0].0.clone();
        // A journal from before 2.0.17: no recorded name. The import had
        // finished and a site has written to the table since.
        journal.pending_reimports = vec!["shop/caf@0p.ibd".into()];
        journal.set(&work, RepairStep::Restarted).unwrap();
        std::fs::write(&live, b"ibd bytes + a newer row").unwrap();

        // The first lookup fails (a busy server), every later one works.
        let lookups = std::cell::Cell::new(0);
        let flaky = |encoded: &str| {
            lookups.set(lookups.get() + 1);
            let mut names = ServerNames::new();
            if lookups.get() > 1 {
                names.insert(encoded.to_owned(), ("shop".into(), "café".into()));
            }
            names
        };
        let tables = PendingTables::new(BTreeMap::new(), &flaky);
        let no_check = |sql: &str| -> Result<String> { panic!("{sql} ran without a decoded name") };
        let no_import = |file: &str, table: &str| -> (bool, String, bool) {
            panic!("{file} was re-imported as {table}: DISCARD would delete the live file")
        };
        let probe = |file: &str| tables.probe(file, &no_check);
        let retry = |file: &str| tables.retry(file, &copies, &no_import);
        let error = recover_with(&work, &mut journal, &db, &probe, &retry)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("can't be told") && error.contains("shop/caf@0p.ibd"),
            "{error}"
        );
        assert_eq!(lookups.get(), 1, "the name is decided once");
        assert_eq!(std::fs::read(&live).unwrap(), b"ibd bytes + a newer row");
        assert!(
            open_repair(&work).unwrap().is_some(),
            "the repair stays open"
        );

        // The name the repair recorded is used as is: no lookup at all.
        journal
            .pending_names
            .insert("shop/caf@0p.ibd".into(), ("shop".into(), "café".into()));
        let no_lookup = |encoded: &str| -> ServerNames { panic!("asked the server for {encoded}") };
        let tables = PendingTables::new(journal.pending_names.clone(), &no_lookup);
        let check = |sql: &str| {
            assert_eq!(sql, "CHECK TABLE `shop`.`café`");
            Ok("shop.café\tcheck\tstatus\tOK\n".to_string())
        };
        let probe = |file: &str| tables.probe(file, &check);
        let retry = |file: &str| tables.retry(file, &copies, &no_import);
        let report = recover_with(&work, &mut journal, &db, &probe, &retry).unwrap();
        assert!(
            report.message.contains("already been imported"),
            "{}",
            report.message
        );
        assert!(journal.pending_names.is_empty());
        assert!(open_repair(&work).unwrap().is_none());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn only_a_name_that_can_never_be_read_counts_as_unusable() {
        let nothing = |_: &str| ServerNames::new();
        let tables = PendingTables::new(BTreeMap::new(), &nothing);
        let no_check = |sql: &str| -> Result<String> { panic!("{sql}") };
        assert!(matches!(
            tables.probe(r"shop\#sql-1a2b_3.ibd", &no_check),
            TableState::Unusable
        ));
        assert!(matches!(
            tables.probe(r"shop\t#P#p0.ibd", &no_check),
            TableState::Unusable
        ));
        assert!(matches!(
            tables.probe(r"shop\caf@0p.ibd", &no_check),
            TableState::Unknown(_)
        ));
        let (done, detail, resolved) =
            tables.retry(r"shop\#sql-1a2b_3.ibd", Path::new("copies"), &|_, t| {
                panic!("{t}")
            });
        assert!(!done && !resolved && detail.contains("by hand"), "{detail}");
    }

    #[test]
    fn a_journal_without_recorded_names_still_loads() {
        let (base, journal, _) = repair_fixture();
        let mut value = serde_json::to_value(&journal).unwrap();
        value.as_object_mut().unwrap().remove("pending_names");
        let old: RepairJournal = serde_json::from_value(value).unwrap();
        assert!(old.pending_names.is_empty());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn only_a_passing_check_or_a_discarded_table_is_a_known_state() {
        let ok = "shop.orders\tcheck\tstatus\tOK\n";
        assert!(matches!(table_state(Ok(ok.into())), TableState::Usable));
        let discarded_rows =
            "shop.orders\tcheck\tError\tTablespace has been discarded for table `orders`\n\
                              shop.orders\tcheck\terror\tCorrupt\n";
        assert!(matches!(
            table_state(Ok(discarded_rows.into())),
            TableState::Unusable
        ));
        assert!(matches!(
            table_state(Err(MigrateError::GateBlocked(
                "ERROR 1814 (HY000): Tablespace has been discarded for table `orders`".into()
            ))),
            TableState::Unusable
        ));
        assert!(matches!(
            table_state(Err(MigrateError::GateBlocked(
                "ERROR 2002 (HY000): Can't connect to server".into()
            ))),
            TableState::Unknown(_)
        ));
    }

    #[test]
    fn a_failed_record_update_after_the_stop_puts_the_files_back_and_restarts() {
        let (base, mut journal, db) = repair_fixture();
        let work = base.join("work");
        // The journal can't be written: its path is a folder.
        std::fs::create_dir_all(work.join(JOURNAL_FILE)).unwrap();
        let error =
            move_out_and_restart(&work, &mut journal, &db, &base.join("work/repairs/files"))
                .unwrap_err()
                .to_string();
        assert!(
            error.contains("couldn't be updated") && error.contains("MariaDB is running"),
            "{error}"
        );
        assert_eq!(
            std::fs::read(&journal.taken[0].0).unwrap(),
            b"ibd bytes",
            "the file is back"
        );
        assert!(db.running.get());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn an_interrupted_reimport_keeps_the_repair_open_until_it_is_finished() {
        let (base, mut journal, db) = repair_fixture();
        let work = base.join("work");
        std::fs::remove_file(&journal.taken[0].0).unwrap();
        journal.pending_reimports = vec!["shop/orders.ibd".into()];
        journal.set(&work, RepairStep::Restarted).unwrap();
        let unresolved = |_: &str| (false, "taking it out again failed".to_string(), false);
        let error = recover_with(&work, &mut journal, &db, &discarded, &unresolved)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("still aren't finished") && error.contains("shop/orders.ibd"),
            "{error}"
        );
        assert!(
            open_repair(&work).unwrap().is_some(),
            "the repair stays open"
        );
        let finished = |file: &str| {
            assert_eq!(file, "shop/orders.ibd");
            (true, "Imported".to_string(), true)
        };
        let report = recover_with(&work, &mut journal, &db, &discarded, &finished).unwrap();
        assert!(
            report
                .message
                .contains("Interrupted re-imports: shop/orders.ibd: Imported"),
            "{}",
            report.message
        );
        assert!(open_repair(&work).unwrap().is_none());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_failed_start_puts_the_files_back_and_says_whether_mariadb_runs() {
        let (base, mut journal, db) = repair_fixture();
        let work = base.join("work");
        db.fail_start.set(1);
        let error =
            move_out_and_restart(&work, &mut journal, &db, &base.join("work/repairs/files"))
                .unwrap_err()
                .to_string();
        assert!(journal.taken[0].0.exists(), "the file is back");
        assert!(
            db.running.get()
                && error.contains("everything was put back")
                && error.contains("running again"),
            "{error}"
        );
        assert_eq!(
            load_journal(&work).unwrap().unwrap().step,
            RepairStep::FilesOut,
            "journaled before the start"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_crash_before_the_restart_is_recovered_by_putting_the_files_back() {
        let (base, mut journal, db) = repair_fixture();
        let work = base.join("work");
        // The app died after taking the file out with MariaDB stopped.
        std::fs::remove_file(&journal.taken[0].0).unwrap();
        db.running.set(false);
        journal.set(&work, RepairStep::FilesOut).unwrap();
        assert!(
            crate::component_swap::ensure_no_other_update(
                &work,
                crate::component_swap::Component::Php
            )
            .is_err(),
            "other updates wait"
        );
        let report = recover_with(&work, &mut journal, &db, &discarded, &no_retry).unwrap();
        assert_eq!(report.put_back, [journal.taken[0].0.clone()]);
        assert_eq!(std::fs::read(&journal.taken[0].0).unwrap(), b"ibd bytes");
        assert!(db.running.get());
        assert!(open_repair(&work).unwrap().is_none());
        crate::component_swap::ensure_no_other_update(&work, crate::component_swap::Component::Php)
            .unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn after_the_restart_recovery_only_makes_sure_mariadb_runs() {
        let (base, mut journal, db) = repair_fixture();
        let work = base.join("work");
        std::fs::remove_file(&journal.taken[0].0).unwrap();
        db.running.set(false);
        journal.set(&work, RepairStep::Restarted).unwrap();
        let report = recover_with(&work, &mut journal, &db, &discarded, &no_retry).unwrap();
        assert!(
            report.put_back.is_empty() && !journal.taken[0].0.exists(),
            "re-imports may have used it"
        );
        assert_eq!(*db.events.borrow(), ["start"]);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_partial_existing_file_never_closes_recovery_as_successful() {
        let (base, mut journal, db) = repair_fixture();
        std::fs::write(&journal.taken[0].0, b"partial").unwrap();
        db.running.set(false);
        let error = recover_with(&base.join("work"), &mut journal, &db, &discarded, &no_retry)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("differs from its backup"), "{error}");
        assert!(!db.running.get());
        assert_eq!(journal.step, RepairStep::Copied);
        assert_eq!(std::fs::read(&journal.taken[0].0).unwrap(), b"partial");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn space_id_needs_both_header_fields_to_agree() {
        let mut header = [0u8; 42];
        assert_eq!(space_id_from_header(&header), None);
        header[34..38].copy_from_slice(&7u32.to_be_bytes());
        assert_eq!(
            space_id_from_header(&header),
            None,
            "page and space headers disagree"
        );
        header[38..42].copy_from_slice(&7u32.to_be_bytes());
        assert_eq!(space_id_from_header(&header), Some(7));
    }

    #[test]
    fn each_file_is_kept_moved_reimported_or_left_to_a_person() {
        let clashes = vec![
            Clash {
                space_id: 5,
                files: vec![
                    r"blogdb2017\blog_options.ibd".into(),
                    r"crm\assessments.ibd".into(),
                    r"straydb\t.ibd".into(),
                ],
            },
            Clash {
                space_id: 9,
                files: vec![
                    r"shop\orders#P#p0.ibd".into(),
                    r"shop\#sql-1a2b_3.ibd".into(),
                    r"my@002ddb\t.ibd".into(),
                ],
            },
        ];
        let dictionary: BTreeMap<String, u32> = [
            ("blogdb2017/blog_options", 5),
            ("crm/assessments", 6),
            ("shop/orders#p#p0", 7),
            ("my@002ddb/t", 11),
        ]
        .into_iter()
        .map(|(n, s)| (n.to_owned(), s))
        .collect();
        let plan = decide(&clashes, &dictionary, &ServerNames::new(), |_| 100);
        let actions: Vec<(&str, Action, Option<&str>)> = plan
            .iter()
            .map(|f| (f.file.as_str(), f.action, f.table.as_deref()))
            .collect();
        assert_eq!(
            actions,
            [
                (
                    r"blogdb2017\blog_options.ibd",
                    Action::Keep,
                    Some("blogdb2017.blog_options")
                ),
                (
                    r"crm\assessments.ibd",
                    Action::Reimport,
                    Some("crm.assessments")
                ),
                (r"straydb\t.ibd", Action::MoveOut, Some("straydb.t")),
                (r"shop\orders#P#p0.ibd", Action::Manual, None),
                (r"shop\#sql-1a2b_3.ibd", Action::MoveOut, None),
                (r"my@002ddb\t.ibd", Action::Reimport, Some("my-db.t")),
            ]
        );
        assert_eq!(plan[1].server_space_id, Some(6));
        assert!(
            plan[1].reason.contains("expects ID 6"),
            "{}",
            plan[1].reason
        );
    }

    #[test]
    fn file_names_decode_to_sql_names_or_nothing() {
        assert_eq!(
            sql_names("crm/assessments"),
            Some(("crm".into(), "assessments".into()))
        );
        assert_eq!(
            sql_names("my@002ddb/t@0020x"),
            Some(("my-db".into(), "t x".into()))
        );
        assert_eq!(sql_names("shop/#sql-1a2b_3"), None);
        assert_eq!(sql_names("odd/@0g"), None);
        assert_eq!(sql_names("loose"), None);
        // Accented letters use two-character codes only the server knows.
        assert_eq!(sql_names("shop/caf@0p"), None);
        let none = ServerNames::new();
        assert_eq!(
            quoted_table_of(r"crm\assessments.ibd", &none).as_deref(),
            Some("`crm`.`assessments`")
        );
        // A dot in a name must not move the split: `my.db`.`t`, not `my`.`db.t`.
        assert_eq!(
            quoted_table_of(r"my@002edb\t.ibd", &none).as_deref(),
            Some("`my.db`.`t`")
        );
        assert_eq!(
            quoted_table_of(r"s\a@002eb.ibd", &none).as_deref(),
            Some("`s`.`a.b`")
        );
        assert_eq!(quoted_table_of(r"shop\#sql-1a2b_3.ibd", &none), None);
        assert_eq!(quoted_table_of(r"shop\caf@0p.ibd", &none), None);
        let server: ServerNames = [(
            "shop/caf@0p".to_owned(),
            ("shop".to_owned(), "café".to_owned()),
        )]
        .into();
        assert_eq!(
            quoted_table_of(r"shop\caf@0p.ibd", &server).as_deref(),
            Some("`shop`.`café`")
        );
    }

    /// Pass 17 L1: what the server returns for `caf@0p` (`café`) and
    /// `shop@002d@0p` (`shop-é`), checked against MariaDB 10.11.
    #[test]
    fn server_decoded_names_need_utf8_and_an_exact_round_trip() {
        assert_eq!(
            parse_server_names("73686F702DC3A9\t1\t636166C3A9\t1\n"),
            Some(("shop-é".into(), "café".into()))
        );
        // An unknown sequence comes back as `?` and doesn't round-trip.
        assert_eq!(parse_server_names("73686F70\t1\t783F7A7A\t0\n"), None);
        assert_eq!(parse_server_names("\t1\t636166C3A9\t1"), None, "empty name");
        assert_eq!(
            parse_server_names("FF\t1\t636166C3A9\t1"),
            None,
            "not UTF-8"
        );
        assert_eq!(
            parse_server_names("73686F70\t1\t636166C3A9"),
            None,
            "short row"
        );
        assert_eq!(parse_server_names(""), None);
    }

    /// Asks a disposable server (never production) to decode real names.
    /// The root holds `mysql\bin\mysql.exe` and a `mysql\bin\my.ini` naming
    /// its port; root has no password.
    #[test]
    #[ignore = "needs XAMPP_TOOLBOX_TEST_MARIADB_ROOT: a disposable MariaDB, running, reads only"]
    fn a_real_server_decodes_accented_names() {
        let root = PathBuf::from(
            std::env::var_os("XAMPP_TOOLBOX_TEST_MARIADB_ROOT")
                .expect("set XAMPP_TOOLBOX_TEST_MARIADB_ROOT"),
        );
        let names = server_decoded_names(
            &root,
            None,
            [
                "shop@002d@0p/caf@0p",
                "shop/stra@1je",
                "shop/@4g@2wk_@2n@2w",
                "shop/x@zz",
                "shop/#sql-1a2b_3",
                "crm/plain",
            ],
        );
        assert_eq!(
            names.get("shop@002d@0p/caf@0p"),
            Some(&("shop-é".to_owned(), "café".to_owned()))
        );
        assert_eq!(
            names.get("shop/stra@1je"),
            Some(&("shop".to_owned(), "straße".to_owned()))
        );
        assert_eq!(
            names.get("shop/@4g@2wk_@2n@2w"),
            Some(&("shop".to_owned(), "şık_ğı".to_owned()))
        );
        assert!(!names.contains_key("shop/x@zz"), "unknown code: unread");
        assert!(!names.contains_key("shop/#sql-1a2b_3"), "never sent");
        assert!(!names.contains_key("crm/plain"), "read locally, not asked");
    }

    #[test]
    fn an_accented_table_decoded_by_the_server_is_reimported_not_left_to_a_person() {
        let clashes = vec![Clash {
            space_id: 5,
            files: vec![r"shop\caf@0p.ibd".into(), r"shop\stra@1je.ibd".into()],
        }];
        let dictionary: BTreeMap<String, u32> = [
            ("shop/caf@0p".to_owned(), 9),
            ("shop/stra@1je".to_owned(), 5),
        ]
        .into();
        let without = decide(&clashes, &dictionary, &ServerNames::new(), |_| 1);
        assert_eq!(without[0].action, Action::Manual, "unread name: by hand");
        let server: ServerNames = [
            (
                "shop/caf@0p".to_owned(),
                ("shop".to_owned(), "café".to_owned()),
            ),
            (
                "shop/stra@1je".to_owned(),
                ("shop".to_owned(), "straße".to_owned()),
            ),
        ]
        .into();
        let with = decide(&clashes, &dictionary, &server, |_| 1);
        assert_eq!(with[0].action, Action::Reimport);
        assert_eq!(with[0].table.as_deref(), Some("shop.café"));
        assert_eq!(with[1].action, Action::Keep);
        assert_eq!(with[1].table.as_deref(), Some("shop.straße"));
    }

    #[test]
    fn check_table_passes_only_on_ok_without_errors() {
        assert!(check_passed("crm.assessments\tcheck\tstatus\tOK\n"));
        assert!(!check_passed("crm.other\tcheck\tWarning\tInnoDB: The B-tree of index PRIMARY is corrupted.\namm.other\tcheck\terror\tCorrupt\n"));
        assert!(!check_passed("crm.x\tcheck\tError\tTable 'crm.x' doesn't exist in engine\namm.x\tcheck\tstatus\tOperation failed\n"));
        assert!(!check_passed(""));
    }

    #[test]
    fn an_unused_file_takes_its_frm_unless_another_engine_owns_it() {
        let data =
            std::env::temp_dir().join(format!("xampp-tablespaces-{:016x}", rand::random::<u64>()));
        for f in [
            "stray/t.ibd",
            "stray/t.frm",
            "mixed/m.ibd",
            "mixed/m.frm",
            "mixed/m.MYD",
        ] {
            std::fs::create_dir_all(data.join(f).parent().unwrap()).unwrap();
            std::fs::write(data.join(f), "x").unwrap();
        }
        let planned = |file: &str, action| PlannedFile {
            file: file.into(),
            space_id: 1,
            bytes: 1,
            table: None,
            server_space_id: None,
            action,
            reason: String::new(),
        };
        assert_eq!(
            files_of(&planned(r"stray\t.ibd", Action::MoveOut), &data),
            [r"stray\t.ibd", r"stray\t.frm"]
        );
        assert_eq!(
            files_of(&planned(r"mixed\m.ibd", Action::MoveOut), &data),
            [r"mixed\m.ibd"]
        );
        assert_eq!(
            files_of(&planned(r"stray\t.ibd", Action::Reimport), &data),
            [r"stray\t.ibd"]
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn another_components_open_journal_blocks_tablespace_repair_lock() {
        let work = std::env::temp_dir().join(format!(
            "xampp-tablespaces-lock-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            work.join("php-update-journal.json"),
            br#"{"step":"copying"}"#,
        )
        .unwrap();
        assert!(crate::component_swap::ensure_no_other_update(
            &work,
            crate::component_swap::Component::MariaDb
        )
        .is_err());
        let _ = std::fs::remove_dir_all(&work);
    }
}
