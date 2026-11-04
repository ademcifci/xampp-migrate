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
        self.files.iter().any(|f| matches!(f.action, Action::MoveOut | Action::Reimport))
    }
}

pub struct RepairOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub root_password: Option<&'a str>,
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
    std::fs::File::open(path).ok()?.read_exact(&mut header).ok()?;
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
    for entry in walkdir::WalkDir::new(data).into_iter().flatten().filter(|e| e.file_type().is_file()) {
        if !entry.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("ibd")) {
            continue;
        }
        if let (Some(id), Ok(rel)) = (ibd_space_id(entry.path()), entry.path().strip_prefix(data)) {
            space_ids.entry(id).or_default().push(rel.display().to_string());
        }
    }
    clashes_from(space_ids)
}

/// The check's finding for `clashes`, or `None` when there are none.
pub(crate) fn clashes_message(clashes: &[Clash]) -> Option<String> {
    if clashes.is_empty() {
        return None;
    }
    let groups: Vec<String> = clashes.iter().map(|c| format!("{} (ID {})", c.files.join(" and "), c.space_id)).collect();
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
    let root = super::resolve_root(xampp_root)?;
    let data = root.join("mysql").join("data");
    let control = super::control::for_install(&root)?;
    if !control.is_running() {
        return Err(MigrateError::GateBlocked(format!(
            "MariaDB ({}) isn't running. Start it and look again: the repair asks the server which files it uses.",
            control.describe()
        )));
    }
    let found = clashes(&data);
    let dictionary = if found.is_empty() { BTreeMap::new() } else { server_tablespaces(&root, password)? };
    let files = decide(&found, &dictionary, |rel| std::fs::metadata(data.join(rel)).map(|m| m.len()).unwrap_or(0));
    let restart_needed = files.iter().any(|f| f.action == Action::Reimport);
    Ok(RepairPlan { xampp_root: root, server: control.describe(), files, restart_needed })
}

/// Table name (lower case, as InnoDB writes it on Windows) → tablespace ID.
fn server_tablespaces(root: &Path, password: Option<&str>) -> Result<BTreeMap<String, u32>> {
    let out = super::switch::sql(root, "mysql.exe", password, &["-N", "-B", "-e", "SELECT NAME, SPACE FROM information_schema.INNODB_SYS_TABLES"])?;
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
    file.strip_suffix(".ibd").or_else(|| file.strip_suffix(".IBD")).unwrap_or(file).replace('\\', "/")
}

fn decide(clashes: &[Clash], dictionary: &BTreeMap<String, u32>, bytes: impl Fn(&str) -> u64) -> Vec<PlannedFile> {
    let mut out = Vec::new();
    for clash in clashes {
        for file in &clash.files {
            let inner = encoded_name(file);
            let table = sql_names(&inner).map(|(schema, table)| format!("{schema}.{table}"));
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
            out.push(PlannedFile { file: file.clone(), space_id: clash.space_id, bytes: bytes(file), table, server_space_id, action, reason });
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

/// The SQL for an `.ibd` file's table, from the file name itself: the
/// `schema.table` shown to the person can't be split back when either name
/// contains a dot (`@002e`), and the wrong split would DISCARD another table.
fn quoted_table_of(file: &str) -> Option<String> {
    let (schema, name) = sql_names(&encoded_name(file))?;
    Some(format!("`{}`.`{}`", schema.replace('`', "``"), name.replace('`', "``")))
}

/// The files that leave the data folder for `f`: its `.ibd`, and for an
/// unused file its table's `.frm` too (unless a MyISAM or Aria table owns it).
fn files_of(f: &PlannedFile, data: &Path) -> Vec<String> {
    let mut files = vec![f.file.clone()];
    if f.action == Action::MoveOut {
        let stem = &f.file[..f.file.len() - ".ibd".len()];
        let other_engine = ["MYD", "MAD"].iter().any(|ext| data.join(format!("{stem}.{ext}")).exists());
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
    std::fs::copy(from, to)?;
    if crate::hash::sha256_file(from)? != crate::hash::sha256_file(to)? {
        return Err(MigrateError::GateBlocked(format!("the copy of {} doesn't match the original; nothing was changed", from.display())));
    }
    Ok(())
}

/// Puts back every file taken out of the data folder (after a failure).
fn put_back(taken: &[(PathBuf, PathBuf)]) {
    for (original, copy) in taken {
        if !original.exists() {
            let _ = std::fs::copy(copy, original);
        }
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
    let _production = crate::safety_io::operation_lock(&root)?;
    crate::component_swap::ensure_no_other_update(&work, crate::component_swap::Component::MariaDb)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(&work, "repairing MariaDB's tablespaces")?;
    crate::install_registry::claim(&root, &work, crate::install_registry::Scope::Upgrade)?;
    let _operation = crate::work_root_guard::assert_independent_work_root_access(&work, "repair MariaDB's tablespaces")?;
    if super::switch::load_journal(&work)?.is_some_and(|j| j.is_open()) {
        return Err(MigrateError::GateBlocked("a MariaDB update is still open; finish it or roll it back first".into()));
    }

    progress("Checking the files again");
    let plan = plan(Some(&root), options.root_password)?;
    if plan.files != options.expected {
        return Err(MigrateError::GateBlocked("The files or the server changed since you looked. Look at the files again, then repair.".into()));
    }
    if !plan.has_work() {
        return Err(MigrateError::GateBlocked("There's nothing this repair can change here.".into()));
    }
    let control = super::switch::db_control(&root, options.allow_production_writes, options.root_password)?;
    let data = root.join("mysql").join("data");
    let chosen: Vec<&PlannedFile> = plan.files.iter().filter(|f| matches!(f.action, Action::MoveOut | Action::Reimport)).collect();
    let needed: u64 = chosen.iter().flat_map(|f| files_of(f, &data)).map(|rel| std::fs::metadata(data.join(rel)).map(|m| m.len()).unwrap_or(0)).sum();
    std::fs::create_dir_all(&work)?;
    if let Some(free) = crate::disk::free_space(&work) {
        if free < needed + FREE_SPACE_MARGIN {
            return Err(MigrateError::GateBlocked(format!("the work folder's drive needs {needed} bytes free for the copies; {free} are free")));
        }
    }

    // 1. Copies, verified, before anything in the data folder changes.
    let backup_dir = work.join(REPAIRS_DIR).join(Utc::now().format("%Y%m%d-%H%M%S").to_string());
    progress("Copying the files to the work folder");
    let mut taken = Vec::new();
    for f in &chosen {
        for rel in files_of(f, &data) {
            let copy = backup_dir.join("files").join(&rel);
            copy_verified(&data.join(&rel), &copy)?;
            taken.push((data.join(&rel), copy));
        }
    }
    crate::safety_io::atomic_write(&backup_dir.join("plan.json"), &serde_json::to_vec_pretty(&plan)?)?;

    // 2. Out of the data folder. Re-importing needs a restart without the
    // files, which also clears InnoDB's in-memory "corrupted" mark.
    if plan.restart_needed {
        progress("Stopping MariaDB");
        control.stop()?;
    }
    for (original, _) in &taken {
        if let Err(e) = std::fs::remove_file(original) {
            put_back(&taken);
            if plan.restart_needed {
                let _ = control.start();
            }
            return Err(MigrateError::GateBlocked(format!("{} couldn't be moved ({e}); everything was put back", original.display())));
        }
    }
    if plan.restart_needed {
        progress("Starting MariaDB");
        if let Err(e) = control.start() {
            put_back(&taken);
            let started_again = control.start().is_ok();
            return Err(MigrateError::GateBlocked(format!(
                "MariaDB didn't start without the files ({e}). They were put back{}.",
                if started_again { " and MariaDB is running again" } else { "; start MariaDB yourself" }
            )));
        }
    }

    // 3. Re-imports.
    let mut outcomes = Vec::new();
    for f in &chosen {
        let outcome = match f.action {
            Action::Reimport => match quoted_table_of(&f.file) {
                Some(sql_table) => {
                    progress(&format!("Importing {} again", f.table.as_deref().unwrap_or(&f.file)));
                    reimport(&root, options.root_password, &sql_table, &data.join(&f.file), &backup_dir.join("files").join(&f.file))
                }
                // `decide` only plans a re-import for a readable name.
                None => (false, format!("{}'s table name can't be read safely, so it wasn't imported. The original file is kept at {}.", f.file, backup_dir.join("files").join(&f.file).display())),
            },
            _ => (true, format!("Moved to {}.", backup_dir.join("files").join(&f.file).display())),
        };
        outcomes.push(FileOutcome { file: f.file.clone(), table: f.table.clone(), action: f.action, done: outcome.0, detail: outcome.1 });
    }

    progress("Checking the data folder again");
    let report = RepairReport { restarted: plan.restart_needed, outcomes, remaining: clashes(&data), finished_at: Utc::now(), backup_dir: backup_dir.clone() };
    crate::safety_io::atomic_write(&backup_dir.join("report.json"), &serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

/// DISCARD, the file back in place, IMPORT, CHECK TABLE. A failed import or
/// check is undone with DISCARD, so the table is left as unusable as before
/// rather than holding wrong data. (done, what happened)
/// `t` is the quoted SQL table (`quoted_table_of`).
fn reimport(root: &Path, password: Option<&str>, t: &str, target: &Path, copy: &Path) -> (bool, String) {
    let sql = |statement: &str| super::switch::sql(root, "mysql.exe", password, &["-N", "-B", "-e", &format!("SET SESSION foreign_key_checks = 0; {statement}")]);
    let kept = format!("The original file is kept at {}.", copy.display());
    if let Err(e) = sql(&format!("ALTER TABLE {t} DISCARD TABLESPACE")) {
        return (false, format!("The server wouldn't release the table: {e}. {kept}"));
    }
    if let Err(e) = std::fs::copy(copy, target) {
        return (false, format!("The file couldn't be put back ({e}). The table is empty and unusable, as before. {kept}"));
    }
    let checked = sql(&format!("ALTER TABLE {t} IMPORT TABLESPACE")).and_then(|_| sql(&format!("CHECK TABLE {t}")));
    match checked {
        Ok(out) if check_passed(&out) => (true, "Imported under the server's ID; CHECK TABLE reports OK.".into()),
        failed => {
            let why = match failed {
                Ok(out) => format!("CHECK TABLE reports: {}", out.lines().map(str::trim).collect::<Vec<_>>().join(" | ")),
                Err(e) => e.to_string(),
            };
            let _ = sql(&format!("ALTER TABLE {t} DISCARD TABLESPACE"));
            let _ = std::fs::remove_file(target);
            (false, format!("The file doesn't match the table ({why}), so it was taken out again. The table is empty and unusable, as before. {kept}"))
        }
    }
}

/// `CHECK TABLE` output (`-N -B`): a `status OK` row and no `error` row.
fn check_passed(out: &str) -> bool {
    let rows: Vec<Vec<&str>> = out.lines().map(|l| l.split('\t').map(str::trim).collect()).collect();
    let field = |row: &Vec<&str>, i: usize| row.get(i).copied().unwrap_or_default().to_ascii_lowercase();
    rows.iter().any(|r| field(r, 2) == "status" && field(r, 3) == "ok") && !rows.iter().any(|r| field(r, 2) == "error")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_id_needs_both_header_fields_to_agree() {
        let mut header = [0u8; 42];
        assert_eq!(space_id_from_header(&header), None);
        header[34..38].copy_from_slice(&7u32.to_be_bytes());
        assert_eq!(space_id_from_header(&header), None, "page and space headers disagree");
        header[38..42].copy_from_slice(&7u32.to_be_bytes());
        assert_eq!(space_id_from_header(&header), Some(7));
    }

    #[test]
    fn each_file_is_kept_moved_reimported_or_left_to_a_person() {
        let clashes = vec![
            Clash { space_id: 5, files: vec![r"a11ybytes2017\bytes_options.ibd".into(), r"amm\assessments.ibd".into(), r"straydb\t.ibd".into()] },
            Clash { space_id: 9, files: vec![r"shop\orders#P#p0.ibd".into(), r"shop\#sql-1a2b_3.ibd".into(), r"my@002ddb\t.ibd".into()] },
        ];
        let dictionary: BTreeMap<String, u32> = [("a11ybytes2017/bytes_options", 5), ("amm/assessments", 6), ("shop/orders#p#p0", 7), ("my@002ddb/t", 11)]
            .into_iter()
            .map(|(n, s)| (n.to_owned(), s))
            .collect();
        let plan = decide(&clashes, &dictionary, |_| 100);
        let actions: Vec<(&str, Action, Option<&str>)> = plan.iter().map(|f| (f.file.as_str(), f.action, f.table.as_deref())).collect();
        assert_eq!(
            actions,
            [
                (r"a11ybytes2017\bytes_options.ibd", Action::Keep, Some("a11ybytes2017.bytes_options")),
                (r"amm\assessments.ibd", Action::Reimport, Some("amm.assessments")),
                (r"straydb\t.ibd", Action::MoveOut, Some("straydb.t")),
                (r"shop\orders#P#p0.ibd", Action::Manual, None),
                (r"shop\#sql-1a2b_3.ibd", Action::MoveOut, None),
                (r"my@002ddb\t.ibd", Action::Reimport, Some("my-db.t")),
            ]
        );
        assert_eq!(plan[1].server_space_id, Some(6));
        assert!(plan[1].reason.contains("expects ID 6"), "{}", plan[1].reason);
    }

    #[test]
    fn file_names_decode_to_sql_names_or_nothing() {
        assert_eq!(sql_names("amm/assessments"), Some(("amm".into(), "assessments".into())));
        assert_eq!(sql_names("my@002ddb/t@0020x"), Some(("my-db".into(), "t x".into())));
        assert_eq!(sql_names("shop/#sql-1a2b_3"), None);
        assert_eq!(sql_names("odd/@0g"), None);
        assert_eq!(sql_names("loose"), None);
        assert_eq!(quoted_table_of(r"amm\assessments.ibd").as_deref(), Some("`amm`.`assessments`"));
        // A dot in a name must not move the split: `my.db`.`t`, not `my`.`db.t`.
        assert_eq!(quoted_table_of(r"my@002edb\t.ibd").as_deref(), Some("`my.db`.`t`"));
        assert_eq!(quoted_table_of(r"s\a@002eb.ibd").as_deref(), Some("`s`.`a.b`"));
        assert_eq!(quoted_table_of(r"shop\#sql-1a2b_3.ibd"), None);
    }

    #[test]
    fn check_table_passes_only_on_ok_without_errors() {
        assert!(check_passed("amm.assessments\tcheck\tstatus\tOK\n"));
        assert!(!check_passed("amm.other\tcheck\tWarning\tInnoDB: The B-tree of index PRIMARY is corrupted.\namm.other\tcheck\terror\tCorrupt\n"));
        assert!(!check_passed("amm.x\tcheck\tError\tTable 'amm.x' doesn't exist in engine\namm.x\tcheck\tstatus\tOperation failed\n"));
        assert!(!check_passed(""));
    }

    #[test]
    fn an_unused_file_takes_its_frm_unless_another_engine_owns_it() {
        let data = std::env::temp_dir().join(format!("xampp-tablespaces-{:016x}", rand::random::<u64>()));
        for f in ["stray/t.ibd", "stray/t.frm", "mixed/m.ibd", "mixed/m.frm", "mixed/m.MYD"] {
            std::fs::create_dir_all(data.join(f).parent().unwrap()).unwrap();
            std::fs::write(data.join(f), "x").unwrap();
        }
        let planned = |file: &str, action| PlannedFile { file: file.into(), space_id: 1, bytes: 1, table: None, server_space_id: None, action, reason: String::new() };
        assert_eq!(files_of(&planned(r"stray\t.ibd", Action::MoveOut), &data), [r"stray\t.ibd", r"stray\t.frm"]);
        assert_eq!(files_of(&planned(r"mixed\m.ibd", Action::MoveOut), &data), [r"mixed\m.ibd"]);
        assert_eq!(files_of(&planned(r"stray\t.ibd", Action::Reimport), &data), [r"stray\t.ibd"]);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn another_components_open_journal_blocks_tablespace_repair_lock() {
        let work = std::env::temp_dir().join(format!("xampp-tablespaces-lock-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("php-update-journal.json"), br#"{"step":"copying"}"#).unwrap();
        assert!(crate::component_swap::ensure_no_other_update(&work, crate::component_swap::Component::MariaDb).is_err());
        let _ = std::fs::remove_dir_all(&work);
    }
}
