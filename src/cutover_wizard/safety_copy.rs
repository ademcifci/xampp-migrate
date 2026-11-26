//! A copy of one database's files, taken just before the app repairs or
//! rebuilds that database on the live server.
//!
//! Why: a repair of a damaged MyISAM or Aria table rewrites it from the rows
//! it can read and drops the rest, and MariaDB 10.4 has no atomic DDL, so a
//! stop in the middle of `ALTER TABLE … FORCE` can leave orphaned `#sql-*`
//! files. MariaDB itself says to back a table up before either. The database
//! being fixed is, by definition, one the backup couldn't export, so this copy
//! may be the only one that exists.
//!
//! The copy is taken under a server-wide read lock (`FLUSH TABLES WITH READ
//! LOCK`) held on one connection, so MyISAM and Aria files are consistent on
//! disk while they're copied. Server-wide rather than per table, because a
//! crashed table may not open, and a per-table lock would fail on exactly the
//! tables that most need protecting. InnoDB files are copied too, but copying
//! files can't make those restorable (a file copied while the server runs
//! doesn't match its logs), so they go in their own subfolder and
//! `COPY-INFO.txt` says never to copy them back.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::table_sql::{utf8_literal, LiveServer};
use crate::error::{MigrateError, Result};

/// Where the copy went and how much it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SafetyCopy {
    pub(crate) dir: PathBuf,
    pub(crate) bytes: u64,
    /// Tables (file-name stems) whose files can be put back by copying them.
    pub(crate) restorable_tables: Vec<String>,
    /// Tables whose files are kept but can't be put back by copying
    /// (InnoDB, or an engine that can't be told from the files).
    pub(crate) other_tables: Vec<String>,
}

/// What an operation did, with the safety copy it made even when the
/// operation then failed: a copy taken before an error is still a copy the
/// operator should be told about.
pub struct Attempt<T> {
    pub safety_copy: Option<PathBuf>,
    pub result: Result<T>,
}

/// Folder inside the work folder that holds every copy.
pub(crate) const COPIES_FOLDER: &str = "mariadb-repair-copies";
/// Subfolder of a copy that holds the files of tables that can't be put back
/// by copying (InnoDB and unknown engines).
pub(crate) const INNODB_FOLDER: &str = "innodb-do-not-restore";
/// The line of `COPY-INFO.txt` for a copy with nothing restorable in it.
const NONE_RESTORABLE: &str = "None of the tables in this copy can be put back by copying files.";
const MARKER: &str = "xampp-toolbox-locked";
const LOCK_DEADLINE: Duration = Duration::from_secs(60);
const RELEASE_DEADLINE: Duration = Duration::from_secs(10);
const MIN_MARGIN: u64 = 64 * 1024 * 1024;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// A held server-wide read lock. Dropping it without calling `release` still
/// lets the server go: the lock lives and dies with the connection.
pub(crate) trait ReadLockGuard {
    /// Lets writes through again. A failure here isn't a failure of the copy.
    fn release(self: Box<Self>);
}

/// Takes the server-wide read lock.
pub(crate) trait ServerReadLock {
    fn hold(&self) -> Result<Box<dyn ReadLockGuard>>;
}

/// `Err` text, with the "phase gate blocked" prefix of a refusal removed.
pub(crate) fn plain(error: &MigrateError) -> String {
    match error {
        MigrateError::GateBlocked(message) => message.clone(),
        other => other.to_string(),
    }
}

fn refuse(database: &str, why: impl std::fmt::Display) -> MigrateError {
    MigrateError::GateBlocked(format!(
        "a safety copy of {database}'s files couldn't be made ({why}). Nothing was changed"
    ))
}

/// The folder name the server gives `database` on disk, from its hex. Only
/// plain ASCII letters, digits, `_` and `@` (how the server writes everything
/// else, `@0060` for a backtick) are accepted, so the name can't point
/// anywhere but a folder directly inside the data folder.
pub(crate) fn folder_name_from_hex(reply_hex: &str) -> std::result::Result<String, String> {
    let bytes =
        hex::decode(reply_hex.trim()).map_err(|_| "the server's folder name wasn't readable")?;
    let name = String::from_utf8(bytes).map_err(|_| "the server's folder name wasn't readable")?;
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '@')
    {
        return Err(format!(
            "the server's folder name {name:?} isn't a plain name"
        ));
    }
    Ok(name)
}

fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_type().is_symlink() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// The regular files of the database folder with their sizes, refusing a
/// folder that is a link, or holds a subfolder or link (a copy of those
/// wouldn't be the data, and following one could copy something else).
pub(crate) fn plan_source(folder: &Path) -> std::result::Result<Vec<(PathBuf, u64)>, String> {
    let meta = std::fs::symlink_metadata(folder)
        .map_err(|e| format!("its folder {} can't be read: {e}", folder.display()))?;
    if is_reparse_point(&meta) {
        return Err(format!(
            "its folder {} is a link, not a plain folder",
            folder.display()
        ));
    }
    if !meta.is_dir() {
        return Err(format!("{} isn't a folder", folder.display()));
    }
    let mut files = Vec::new();
    let entries = std::fs::read_dir(folder)
        .map_err(|e| format!("its folder {} can't be listed: {e}", folder.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("its folder can't be listed: {e}"))?;
        let meta = std::fs::symlink_metadata(entry.path())
            .map_err(|e| format!("{} can't be read: {e}", entry.path().display()))?;
        if is_reparse_point(&meta) || meta.is_dir() || !meta.is_file() {
            return Err(format!(
                "its folder holds {}, which is a subfolder or link and not a table file",
                entry.file_name().to_string_lossy()
            ));
        }
        files.push((entry.path(), meta.len()));
    }
    files.sort();
    Ok(files)
}

/// Room needed for a copy of `size` bytes: the files plus a tenth (at least
/// 64 MB). `Err` says why not.
pub(crate) fn check_room(
    database: &str,
    size: u64,
    free: Option<u64>,
) -> std::result::Result<(), String> {
    let needed = size.saturating_add((size / 10).max(MIN_MARGIN));
    let mb = |b: u64| b.div_ceil(1024 * 1024);
    match free {
        None => Err(format!(
            "the free space in the work folder couldn't be read, so it isn't known whether there's room for a copy of {database}'s files first"
        )),
        Some(free) if free < needed => Err(format!(
            "there isn't room in the work folder for a copy of {database}'s files first (needs about {} MB, {} MB free)",
            mb(needed),
            free / (1024 * 1024)
        )),
        Some(_) => Ok(()),
    }
}

fn destination(work_root: &Path, folder: &str) -> PathBuf {
    work_root.join(COPIES_FOLDER).join(format!(
        "{folder}-{}-{:04x}",
        chrono::Utc::now().format("%Y%m%d-%H%M%S"),
        rand::random::<u16>()
    ))
}

/// The table a database-folder file belongs to: its name up to the first `.`,
/// with a partition suffix (`#P#p0`, any case) removed. `None` for a file
/// with no extension, which belongs to no table.
fn table_stem(file_name: &str) -> Option<String> {
    let (stem, _) = file_name.split_once('.')?;
    let cut = stem.to_ascii_lowercase().find("#p#");
    let stem = cut.map_or(stem, |at| &stem[..at]);
    (!stem.is_empty()).then(|| stem.to_owned())
}

fn extension(file_name: &str) -> String {
    file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// What can be done with a copy's files, worked out from the file names alone
/// (a crashed table may not report its engine, so the server isn't asked).
#[derive(Debug, Default, PartialEq, Eq)]
struct Classified {
    /// Files that go in the copy's root: restorable tables and `db.opt`.
    root: Vec<PathBuf>,
    /// Files that go in [`INNODB_FOLDER`].
    kept_apart: Vec<PathBuf>,
    /// Restorable table stem to its file names, sorted.
    restorable: std::collections::BTreeMap<String, Vec<String>>,
    /// Stems of tables whose files can't be put back.
    not_restorable: std::collections::BTreeSet<String>,
    /// Stems that have an `.isl` pointer (data kept outside the data folder).
    pointer_only: std::collections::BTreeSet<String>,
}

/// Groups the planned files by table. A table with an `.ibd`, `.isl` or `.cfg`
/// file is InnoDB-like and never restorable; one with `.MYD`/`.MYI`/`.MAD`/
/// `.MAI` and none of those is MyISAM or Aria and restorable; anything else
/// that belongs to a table (only `.frm`, say) can't be told, so isn't
/// restorable either. `db.opt`, trigger-name files and files with no table
/// are "other" and stay in the root.
fn classify(files: &[(PathBuf, u64)]) -> Classified {
    let mut groups: std::collections::BTreeMap<String, Vec<(PathBuf, String)>> = Default::default();
    let mut out = Classified::default();
    for (path, _) in files {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match table_stem(&name) {
            Some(stem) => groups.entry(stem).or_default().push((path.clone(), name)),
            None => out.root.push(path.clone()),
        }
    }
    for (stem, members) in groups {
        let has = |exts: &[&str]| {
            members
                .iter()
                .any(|(_, n)| exts.contains(&extension(n).as_str()))
        };
        if members
            .iter()
            .all(|(_, n)| matches!(extension(n).as_str(), "opt" | "trn"))
        {
            out.root.extend(members.into_iter().map(|(p, _)| p));
        } else if has(&["ibd", "isl", "cfg"]) {
            if has(&["isl"]) {
                out.pointer_only.insert(stem.clone());
            }
            out.not_restorable.insert(stem);
            out.kept_apart.extend(members.into_iter().map(|(p, _)| p));
        } else if has(&["myd", "myi", "mad", "mai"]) {
            let mut names: Vec<String> = members.iter().map(|(_, n)| n.clone()).collect();
            names.sort();
            out.restorable.insert(stem, names);
            out.root.extend(members.into_iter().map(|(p, _)| p));
        } else {
            out.not_restorable.insert(stem);
            out.kept_apart.extend(members.into_iter().map(|(p, _)| p));
        }
    }
    out
}

/// The text of `COPY-INFO.txt` after its header. Restoring is per table,
/// never the whole folder: moving the folder aside would orphan every other
/// table in it.
fn restore_instructions(folder: &str, class: &Classified) -> String {
    let mut text = String::new();
    if class.restorable.is_empty() {
        text.push_str(NONE_RESTORABLE);
        text.push_str("\r\n");
    } else {
        text.push_str(&format!(
            "To put a table back as it was: stop MariaDB, copy that table's files listed below from \
             this folder into mysql\\data\\{folder}\\, replacing the files there, then start \
             MariaDB. Don't move or replace the whole mysql\\data\\{folder} folder; that would \
             orphan its other tables. Names are as stored on disk (non-ASCII characters appear as \
             @XXXX codes).\r\n\r\n"
        ));
        for (stem, names) in &class.restorable {
            text.push_str(&format!("  {stem}: {}\r\n", names.join(", ")));
        }
    }
    if !class.not_restorable.is_empty() {
        let stems: Vec<&str> = class.not_restorable.iter().map(String::as_str).collect();
        text.push_str(&format!(
            "\r\nThe files in {INNODB_FOLDER}\\ belong to InnoDB tables ({}). Don't copy them back: \
             an InnoDB file copied while the server was running doesn't match the server's logs, and \
             putting it back can corrupt this and other tables. They're kept for specialist recovery \
             only.\r\n",
            stems.join(", ")
        ));
    }
    for stem in &class.pointer_only {
        text.push_str(&format!(
            "{stem} stores its data outside the data folder; this copy holds only its pointer (.isl), \
             not its data.\r\n"
        ));
    }
    text
}

/// Whether the copy at `dir` can put any table back, read from its
/// `COPY-INFO.txt`. `true` when that can't be read, so no wrong claim is made.
pub(crate) fn copy_can_restore_something(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("COPY-INFO.txt"))
        .map(|info| !info.contains(NONE_RESTORABLE))
        .unwrap_or(true)
}

/// A short note for reports about a copy that can't put anything back, so the
/// copy isn't read as an undo. Empty otherwise.
pub(crate) fn no_restore_note(dir: &Path) -> &'static str {
    if copy_can_restore_something(dir) {
        ""
    } else {
        " (the copy can't put these tables back: they're InnoDB)"
    }
}

/// Copies `files` into `dest` while `lock` is held. On any failure the lock
/// is let go and `dest` removed.
fn copy_files_locked(
    lock: &dyn ServerReadLock,
    files: &[(PathBuf, PathBuf)],
    dest: &Path,
    database: &str,
) -> Result<u64> {
    let guard = lock.hold()?;
    let copied = (|| -> Result<u64> {
        let mut total = 0;
        for (index, (from, to)) in files.iter().enumerate() {
            crate::jobs::check_cancelled()?;
            crate::jobs::report_progress(&format!(
                "Copying {database}'s files ({} of {})",
                index + 1,
                files.len()
            ));
            // Antivirus can hold a file for a moment.
            crate::component_swap::retry_io_value(crate::component_swap::FILE_LOCK_TIMEOUT, || {
                std::fs::copy(from, to)
            })
            .map_err(|e| {
                refuse(
                    database,
                    format!("{} couldn't be copied: {e}", from.display()),
                )
            })?;
            let (source_len, copy_len) = (
                std::fs::metadata(from).map(|m| m.len()),
                std::fs::metadata(to).map(|m| m.len()),
            );
            match (source_len, copy_len) {
                (Ok(a), Ok(b)) if a == b => total += b,
                _ => {
                    return Err(refuse(
                        database,
                        format!(
                            "the copy of {} isn't the same size as the original",
                            from.display()
                        ),
                    ))
                }
            }
        }
        Ok(total)
    })();
    match copied {
        Ok(total) => {
            guard.release();
            Ok(total)
        }
        Err(e) => {
            // Dropping the guard ends the connection, and the lock with it.
            drop(guard);
            let _ = std::fs::remove_dir_all(dest);
            Err(e)
        }
    }
}

/// Everything after the folder is known: checks, destination, locked copy,
/// `COPY-INFO.txt`. Separate from the server lookup so a fake lock can drive
/// it in tests.
pub(crate) fn make_copy(
    lock: &dyn ServerReadLock,
    source: &Path,
    folder: &str,
    work_root: &Path,
    free: Option<u64>,
    database: &str,
    purpose: &str,
) -> Result<SafetyCopy> {
    let files = plan_source(source).map_err(|why| refuse(database, why))?;
    let size: u64 = files.iter().map(|(_, len)| len).sum();
    check_room(database, size, free)
        .map_err(|why| MigrateError::GateBlocked(format!("{why}. Nothing was changed")))?;
    let dest = destination(work_root, folder);
    std::fs::create_dir_all(&dest).map_err(|e| {
        refuse(
            database,
            format!("{} couldn't be created: {e}", dest.display()),
        )
    })?;
    // Sorted out before the lock, so the locked part is only copying.
    let class = classify(&files);
    if !class.kept_apart.is_empty() {
        std::fs::create_dir_all(dest.join(INNODB_FOLDER)).map_err(|e| {
            let _ = std::fs::remove_dir_all(&dest);
            refuse(
                database,
                format!("{INNODB_FOLDER} couldn't be created: {e}"),
            )
        })?;
    }
    let pairs: Vec<(PathBuf, PathBuf)> = class
        .root
        .iter()
        .map(|p| (p, dest.clone()))
        .chain(
            class
                .kept_apart
                .iter()
                .map(|p| (p, dest.join(INNODB_FOLDER))),
        )
        .map(|(from, dir)| {
            let to = dir.join(from.file_name().unwrap_or_default());
            (from.clone(), to)
        })
        .collect();
    let bytes = match copy_files_locked(lock, &pairs, &dest, database) {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dest);
            return Err(e);
        }
    };
    let info = format!(
        "XAMPP Toolbox safety copy\r\n\
         \r\n\
         Database: {database}\r\n\
         Source folder: {}\r\n\
         Taken (UTC): {}\r\n\
         Before: {purpose}\r\n\
         \r\n\
         {}",
        source.display(),
        chrono::Utc::now().format("%Y-%m-%d %H:%M:%S"),
        restore_instructions(folder, &class),
    );
    if let Err(e) = std::fs::write(dest.join("COPY-INFO.txt"), info.as_bytes()) {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(refuse(
            database,
            format!("COPY-INFO.txt couldn't be written: {e}"),
        ));
    }
    crate::diagnostics::record(
        "database_safety_copy",
        purpose,
        &format!(
            "{database}: {bytes} bytes in {} files ({} restorable tables, {} not restorable) to {}",
            files.len(),
            class.restorable.len(),
            class.not_restorable.len(),
            dest.display()
        ),
    );
    Ok(SafetyCopy {
        dir: dest,
        bytes,
        restorable_tables: class.restorable.into_keys().collect(),
        other_tables: class.not_restorable.into_iter().collect(),
    })
}

/// The real server-wide read lock: a `mysql` client left running with the lock
/// held. Dropping the guard kills the client, which drops the lock.
struct MysqlReadLock<'a> {
    server: &'a LiveServer<'a>,
}

struct HeldClient {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    _defaults: Option<crate::production_endpoints::MysqlClientDefaults>,
}

impl HeldClient {
    fn kill(&mut self) {
        self.stdin = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for HeldClient {
    fn drop(&mut self) {
        self.kill();
    }
}

impl ReadLockGuard for HeldClient {
    fn release(mut self: Box<Self>) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"UNLOCK TABLES;\n");
            // Closing stdin ends the client's session.
        }
        let started = Instant::now();
        if let Some(child) = self.child.as_mut() {
            while started.elapsed() < RELEASE_DEADLINE {
                match child.try_wait() {
                    Ok(Some(_)) => {
                        self.child = None;
                        return;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                    Err(_) => break,
                }
            }
        }
        // Still running, or can't be asked: the lock goes with the connection.
        self.kill();
    }
}

impl ServerReadLock for MysqlReadLock<'_> {
    fn hold(&self) -> Result<Box<dyn ReadLockGuard>> {
        let (mut command, defaults) = self.server.client("mysql.exe")?;
        command.args(["-N", "-B", "--raw", "--unbuffered"]);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
        // Ends with the app even if it crashes. The lock lives exactly as long
        // as this client, so a client left behind by an abnormal exit (a crash,
        // "End task") would hold FLUSH TABLES WITH READ LOCK and block every
        // write on the server until MariaDB was restarted. If it can't be tied
        // to the app, don't take the lock at all.
        if let Err(e) = crate::owned_process::end_with_this_process(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(MigrateError::Other(format!(
                "the database client holding the read lock couldn't be tied to this app ({e}), so a crash could leave the server's writes blocked"
            )));
        }
        let stdout = child.stdout.take();
        let stderr = crate::platform::drain_pipe(child.stderr.take());
        let mut held = HeldClient {
            stdin: child.stdin.take(),
            child: Some(child),
            _defaults: defaults,
        };
        let sent = held.stdin.as_mut().map(|stdin| {
            stdin
                .write_all(
                    format!(
                        "SET SESSION lock_wait_timeout = 30;\nFLUSH TABLES WITH READ LOCK;\nSELECT '{MARKER}';\n"
                    )
                    .as_bytes(),
                )
                .and_then(|_| stdin.flush())
        });
        // Lines are read on a thread so the wait below can also watch the
        // clock and a cancel.
        let (lines_tx, lines): (_, Receiver<String>) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Some(out) = stdout {
                for line in std::io::BufReader::new(out).lines().map_while(|l| l.ok()) {
                    if lines_tx.send(line).is_err() {
                        break;
                    }
                }
            }
        });
        let why = if let Some(Err(e)) = sent {
            Some(format!("the lock request couldn't be sent: {e}"))
        } else {
            wait_for_marker(&lines)
        };
        match why {
            None => Ok(Box::new(held)),
            Some(why) => {
                held.kill();
                let detail = String::from_utf8_lossy(
                    &stderr
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap_or_default(),
                )
                .trim()
                .to_owned();
                if why == "cancelled" {
                    return Err(MigrateError::Cancelled);
                }
                Err(MigrateError::Other(if detail.is_empty() {
                    why
                } else {
                    format!("{why}: {detail}")
                }))
            }
        }
    }
}

/// `None` once the marker line has arrived (the lock is held); otherwise why
/// it hasn't: the client ended, the deadline passed, or a cancel.
fn wait_for_marker(lines: &Receiver<String>) -> Option<String> {
    let started = Instant::now();
    loop {
        if crate::jobs::check_cancelled().is_err() {
            return Some("cancelled".into());
        }
        if started.elapsed() >= LOCK_DEADLINE {
            return Some(format!(
                "the server didn't grant the read lock within {} seconds",
                LOCK_DEADLINE.as_secs()
            ));
        }
        match lines.recv_timeout(Duration::from_millis(100)) {
            Ok(line) if line.trim() == MARKER => return None,
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Some("the database client ended before the lock was granted".into())
            }
        }
    }
}

/// Copies `database`'s files to a new folder in `work_root` and says where.
/// Nothing in the database changes. `purpose` is `repair` or `rebuild`.
pub(crate) fn copy_database_files(
    root: &Path,
    work_root: &Path,
    password: Option<&str>,
    database: &str,
    purpose: &str,
) -> Result<SafetyCopy> {
    let server = LiveServer { root, password };
    // The folder name comes from the server, which knows how it encodes this
    // name (accents and symbols included); nothing here guesses.
    let script = format!(
        "SELECT HEX(CAST(CONVERT({} USING filename) AS BINARY));\n",
        utf8_literal(database)
    );
    let (status, stdout, stderr) = server.run_sql(&script, &[])?;
    if !status.success() {
        return Err(refuse(
            database,
            format!(
                "the server wouldn't give its folder name: {}",
                stderr.trim()
            ),
        ));
    }
    let reply = stdout
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let folder = folder_name_from_hex(reply).map_err(|why| refuse(database, why))?;
    let source =
        PathBuf::from(crate::phpmyadmin_update::schema::expected_data_dir(root)).join(&folder);
    crate::jobs::report_progress(&format!(
        "Copying {database}'s files before the {purpose} (database writes pause until the copy finishes)"
    ));
    std::fs::create_dir_all(work_root).map_err(|e| refuse(database, e))?;
    make_copy(
        &MysqlReadLock { server: &server },
        &source,
        &folder,
        work_root,
        crate::disk::free_space(work_root),
        database,
        purpose,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn only_plain_server_folder_names_are_accepted() {
        let hexed = |s: &str| hex::encode(s.as_bytes());
        assert_eq!(
            folder_name_from_hex(&hexed("odd@0060db")).unwrap(),
            "odd@0060db"
        );
        assert_eq!(
            folder_name_from_hex(&hexed("caf@00e9_db")).unwrap(),
            "caf@00e9_db"
        );
        for bad in ["..", "a\\b", "a/b", "", "café", "a b", "a.b", "a$"] {
            assert!(folder_name_from_hex(&hexed(bad)).is_err(), "{bad:?}");
        }
        assert!(folder_name_from_hex("zz").is_err());
    }

    #[test]
    fn room_is_the_files_plus_a_tenth_and_at_least_64_mb() {
        const MB: u64 = 1024 * 1024;
        assert!(check_room("db", 1000 * MB, Some(1100 * MB)).is_ok());
        let short = check_room("db", 1000 * MB, Some(1099 * MB)).unwrap_err();
        assert!(
            short.contains("isn't room in the work folder for a copy of db's files first")
                && short.contains("1100 MB")
                && short.contains("1099 MB"),
            "{short}"
        );
        assert!(check_room("db", MB, Some(MB + 64 * MB)).is_ok());
        assert!(check_room("db", MB, Some(64 * MB)).is_err());
        assert!(check_room("db", MB, None)
            .unwrap_err()
            .contains("couldn't be read"));
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("xampp-safety-{tag}-{:016x}", rand::random::<u64>()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct FakeLock {
        events: Rc<RefCell<Vec<String>>>,
        fail: bool,
    }
    struct FakeGuard(Rc<RefCell<Vec<String>>>, bool);
    impl ReadLockGuard for FakeGuard {
        fn release(mut self: Box<Self>) {
            self.0.borrow_mut().push("released".into());
            self.1 = true;
        }
    }
    impl Drop for FakeGuard {
        fn drop(&mut self) {
            if !self.1 {
                self.0.borrow_mut().push("dropped".into());
            }
        }
    }
    impl ServerReadLock for FakeLock {
        fn hold(&self) -> Result<Box<dyn ReadLockGuard>> {
            if self.fail {
                return Err(MigrateError::Other("the server refused the lock".into()));
            }
            self.events.borrow_mut().push("locked".into());
            Ok(Box::new(FakeGuard(self.events.clone(), false)))
        }
    }

    fn source_with(files: &[(&str, &[u8])]) -> (TempDir, PathBuf) {
        let t = TempDir::new("src");
        let folder = t.0.join("data").join("shop");
        std::fs::create_dir_all(&folder).unwrap();
        for (name, body) in files {
            std::fs::write(folder.join(name), body).unwrap();
        }
        (t, folder)
    }

    #[test]
    fn the_copy_is_taken_while_the_lock_is_held_and_has_every_file_and_the_notes() {
        let (_src, folder) = source_with(&[
            ("orders.MYD", b"rows"),
            ("orders.MYI", b"index"),
            ("db.opt", b"opt"),
        ]);
        let work = TempDir::new("work");
        let events = Rc::new(RefCell::new(Vec::new()));
        let lock = FakeLock {
            events: events.clone(),
            fail: false,
        };
        let copy = make_copy(
            &lock,
            &folder,
            "shop",
            &work.0,
            Some(u64::MAX),
            "shop",
            "repair",
        )
        .unwrap();
        assert_eq!(*events.borrow(), ["locked", "released"]);
        assert_eq!(copy.bytes, 4 + 5 + 3);
        assert!(copy.dir.starts_with(work.0.join(COPIES_FOLDER)));
        for (name, body) in [
            ("orders.MYD", &b"rows"[..]),
            ("orders.MYI", b"index"),
            ("db.opt", b"opt"),
        ] {
            assert_eq!(std::fs::read(copy.dir.join(name)).unwrap(), body);
        }
        let info = std::fs::read_to_string(copy.dir.join("COPY-INFO.txt")).unwrap();
        assert!(
            info.contains("Database: shop")
                && info.contains("Before: repair")
                && info.contains("stop MariaDB")
                && info.contains("  orders: orders.MYD, orders.MYI"),
            "{info}"
        );
        assert_eq!(copy.restorable_tables, ["orders"]);
        assert!(copy.other_tables.is_empty());
    }

    fn take(files: &[(&str, &[u8])]) -> (SafetyCopy, String) {
        let (_src, folder) = source_with(files);
        let work = TempDir::new("work");
        let lock = FakeLock {
            events: Rc::default(),
            fail: false,
        };
        let copy = make_copy(
            &lock,
            &folder,
            "shop",
            &work.0,
            Some(u64::MAX),
            "shop",
            "repair",
        )
        .unwrap();
        let info = std::fs::read_to_string(copy.dir.join("COPY-INFO.txt")).unwrap();
        // Keep the copy alive past the temp folders for inspection.
        let keep =
            std::env::temp_dir().join(format!("xampp-safety-keep-{:016x}", rand::random::<u64>()));
        copy_dir(&copy.dir, &keep);
        let kept = SafetyCopy { dir: keep, ..copy };
        (kept, info)
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            let target = to.join(e.file_name());
            if e.path().is_dir() {
                copy_dir(&e.path(), &target);
            } else {
                std::fs::copy(e.path(), target).unwrap();
            }
        }
    }

    #[test]
    fn a_mixed_folder_restores_per_table_and_keeps_innodb_files_apart() {
        let (copy, info) = take(&[
            ("orders.frm", b"f"),
            ("orders.MYD", b"rows"),
            ("orders.MYI", b"index"),
            ("posts.frm", b"f"),
            ("posts.ibd", b"pages"),
            ("db.opt", b"opt"),
        ]);
        for name in ["orders.frm", "orders.MYD", "orders.MYI", "db.opt"] {
            assert!(copy.dir.join(name).is_file(), "{name} in the root");
        }
        for name in ["posts.frm", "posts.ibd"] {
            assert!(!copy.dir.join(name).exists(), "{name} not in the root");
            assert!(copy.dir.join(INNODB_FOLDER).join(name).is_file(), "{name}");
        }
        assert!(
            info.contains("  orders: orders.MYD, orders.MYI, orders.frm"),
            "{info}"
        );
        assert!(!info.contains("  posts:"), "{info}");
        assert!(
            info.contains("innodb-do-not-restore\\ belong to InnoDB tables (posts)"),
            "{info}"
        );
        assert!(
            !info.contains("move mysql\\data") && info.contains("Don't move or replace the whole"),
            "{info}"
        );
        assert!(
            info.contains("\r\n"),
            "COPY-INFO.txt uses CRLF line endings"
        );
        assert_eq!(copy.restorable_tables, ["orders"]);
        assert_eq!(copy.other_tables, ["posts"]);
        let _ = std::fs::remove_dir_all(&copy.dir);
    }

    #[test]
    fn an_innodb_only_folder_says_nothing_can_be_put_back() {
        let (copy, info) = take(&[("a.frm", b"f"), ("a.ibd", b"p"), ("db.opt", b"o")]);
        assert!(
            info.contains("None of the tables in this copy can be put back by copying files."),
            "{info}"
        );
        assert!(copy.restorable_tables.is_empty());
        assert!(!copy_can_restore_something(&copy.dir));
        assert!(no_restore_note(&copy.dir).contains("can't put these tables back"));
        let _ = std::fs::remove_dir_all(&copy.dir);
    }

    #[test]
    fn aria_and_partitioned_myisam_tables_are_restorable_under_one_stem() {
        let (copy, info) = take(&[
            ("t.frm", b"f"),
            ("t.par", b"par"),
            ("t#P#p0.MYD", b"d"),
            ("t#P#p0.MYI", b"i"),
            ("pages.frm", b"f"),
            ("pages.MAD", b"d"),
            ("pages.MAI", b"i"),
        ]);
        assert_eq!(copy.restorable_tables, ["pages", "t"]);
        assert!(copy.other_tables.is_empty());
        assert!(
            info.contains("  t: t#P#p0.MYD, t#P#p0.MYI, t.frm, t.par"),
            "{info}"
        );
        assert!(copy.dir.join("pages.MAD").is_file() && copy.dir.join("t#P#p0.MYD").is_file());
        assert!(!copy.dir.join(INNODB_FOLDER).exists());
        assert!(copy_can_restore_something(&copy.dir));
        let _ = std::fs::remove_dir_all(&copy.dir);
    }

    #[test]
    fn a_table_with_only_a_pointer_file_says_its_data_isnt_in_the_copy() {
        let (copy, info) = take(&[("big.frm", b"f"), ("big.isl", b"D:\\data\\big.ibd")]);
        assert!(
            info.contains("big stores its data outside the data folder")
                && info.contains("only its pointer (.isl)"),
            "{info}"
        );
        assert!(copy.dir.join(INNODB_FOLDER).join("big.isl").is_file());
        let _ = std::fs::remove_dir_all(&copy.dir);
    }

    #[test]
    fn table_stems_drop_extensions_and_partition_suffixes() {
        assert_eq!(table_stem("t#P#p0#SP#s1.MYD").as_deref(), Some("t"));
        assert_eq!(table_stem("t#p#P1.ibd").as_deref(), Some("t"));
        assert_eq!(table_stem("a.b.frm").as_deref(), Some("a"));
        assert_eq!(table_stem("noext"), None);
    }

    #[test]
    fn a_lock_that_cant_be_taken_leaves_nothing_behind_and_nothing_copied() {
        let (_src, folder) = source_with(&[("t.MYD", b"x")]);
        let work = TempDir::new("work");
        let lock = FakeLock {
            events: Rc::default(),
            fail: true,
        };
        assert!(make_copy(
            &lock,
            &folder,
            "shop",
            &work.0,
            Some(u64::MAX),
            "shop",
            "rebuild"
        )
        .is_err());
        let left: Vec<_> = std::fs::read_dir(work.0.join(COPIES_FOLDER))
            .map(|d| d.collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_copy_that_fails_lets_the_lock_go_and_removes_the_partial_folder() {
        let (_src, folder) = source_with(&[("a.MYD", b"x"), ("b.MYD", b"y")]);
        // Planned, then one file disappears before it can be copied.
        let work = TempDir::new("work");
        let dest = work.0.join("copy");
        let files: Vec<(PathBuf, PathBuf)> = plan_source(&folder)
            .unwrap()
            .into_iter()
            .map(|(from, _)| {
                let to = dest.join(from.file_name().unwrap());
                (from, to)
            })
            .collect();
        std::fs::remove_file(folder.join("b.MYD")).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let lock = FakeLock {
            events: events.clone(),
            fail: false,
        };
        let err = copy_files_locked(&lock, &files, &dest, "shop")
            .unwrap_err()
            .to_string();
        assert!(err.contains("Nothing was changed"), "{err}");
        assert_eq!(
            *events.borrow(),
            ["locked", "dropped"],
            "the lock is let go, not released as a success"
        );
        assert!(!dest.exists());
    }

    #[test]
    fn a_folder_with_a_subfolder_a_missing_folder_or_no_room_is_refused_before_any_lock() {
        let (_src, folder) = source_with(&[("t.MYD", b"x")]);
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        let work = TempDir::new("work");
        let events = Rc::new(RefCell::new(Vec::new()));
        let lock = FakeLock {
            events: events.clone(),
            fail: false,
        };
        let refused = make_copy(
            &lock,
            &folder,
            "shop",
            &work.0,
            Some(u64::MAX),
            "shop",
            "repair",
        )
        .unwrap_err()
        .to_string();
        assert!(
            refused.contains("subfolder or link") && refused.contains("Nothing was changed"),
            "{refused}"
        );
        let missing = make_copy(
            &lock,
            &folder.join("nope"),
            "nope",
            &work.0,
            Some(u64::MAX),
            "shop",
            "repair",
        );
        assert!(missing.is_err());

        std::fs::remove_dir(folder.join("sub")).unwrap();
        let no_room = make_copy(&lock, &folder, "shop", &work.0, Some(1), "shop", "repair")
            .unwrap_err()
            .to_string();
        assert!(
            no_room.contains("isn't room") && no_room.contains("Nothing was changed"),
            "{no_room}"
        );
        let unknown = make_copy(&lock, &folder, "shop", &work.0, None, "shop", "repair")
            .unwrap_err()
            .to_string();
        assert!(unknown.contains("Nothing was changed"), "{unknown}");
        assert!(
            events.borrow().is_empty(),
            "no lock was taken for any refusal"
        );
        assert!(!work.0.join(COPIES_FOLDER).exists());
    }
}
