//! Rebuilding tables whose export failed with error 1707
//! (`ER_TABLE_NEEDS_REBUILD`, "Table rebuild required"). The server is saying
//! an older server wrote the table's definition in a format it won't describe
//! any more (typically pre-5.0 DECIMAL, VARCHAR or temporal columns). The data
//! is intact, and `ALTER TABLE … FORCE`, the fix the server itself names,
//! rewrites the table in the current format without changing its contents.
//!
//! The rebuild changes the live database, so it is gated like repair: the
//! server on the install's port must be the install's own (checked before the
//! read-only scan and again just before the first `ALTER`), and the callers
//! require administrator rights and the XAMPP folder typed. It refuses before
//! changing anything when the data drive lacks room for a copy of the tables.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, ExitStatus};

use crate::error::{MigrateError, Result};

/// What a rebuild did. Table names are without the database prefix.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RebuildOutcome {
    pub(crate) rebuilt: Vec<String>,
    /// The table whose `ALTER` failed, and why. The rebuild stops there.
    pub(crate) failed: Option<(String, String)>,
    /// Tables not reached because of the failure or a cancel.
    pub(crate) not_attempted: Vec<String>,
    /// What the check after the rebuild still reports as needing one.
    pub(crate) still_needing: Vec<String>,
}

impl RebuildOutcome {
    pub(crate) fn done(&self) -> bool {
        self.failed.is_none() && self.not_attempted.is_empty() && self.still_needing.is_empty()
    }

    /// One line for the report: what was rebuilt, and what wasn't.
    pub(crate) fn detail(&self) -> String {
        let mut parts = Vec::new();
        if !self.rebuilt.is_empty() {
            parts.push(format!("rebuilt {}", self.rebuilt.join(", ")));
        }
        if let Some((table, why)) = &self.failed {
            parts.push(format!("rebuilding {table} failed: {why}"));
        }
        if !self.not_attempted.is_empty() {
            parts.push(format!("not reached: {}", self.not_attempted.join(", ")));
        }
        if !self.still_needing.is_empty() {
            parts.push(format!(
                "still need a rebuild: {}",
                self.still_needing.join(", ")
            ));
        }
        if parts.is_empty() {
            "no table needed a rebuild".into()
        } else {
            parts.join("; ")
        }
    }
}

/// What `CHECK TABLE … FOR UPGRADE` reported for one database's tables.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct UpgradeCheck {
    /// Tables the server says need a rebuild or an upgrade.
    pub(crate) needs_rebuild: BTreeSet<String>,
    /// Tables that didn't check OK for another reason.
    pub(crate) other: BTreeSet<String>,
}

fn says_rebuild(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("rebuild required")
        || t.contains("upgrade required")
        || (t.contains("alter table") && t.contains("force"))
}

/// Reads the reply to a script of `CHECK TABLE … FOR UPGRADE` statements, one
/// per line, for `tables` in that order. `stdout` holds the result rows
/// (`db.table`, `check`, type, text, tab-separated); a statement the server
/// refused outright shows only on `stderr`, as `ERROR … at line N: …`, and
/// line N is `tables[N - 1]`.
pub(crate) fn parse_check_reply(
    stdout: &str,
    stderr: &str,
    database: &str,
    tables: &[String],
) -> UpgradeCheck {
    let mut result = UpgradeCheck::default();
    let prefix = format!("{database}.");
    let mut file = |table: &str, kind: &str, text: &str| {
        if says_rebuild(text) {
            result.needs_rebuild.insert(table.to_owned());
        } else if kind.eq_ignore_ascii_case("error")
            || (kind.eq_ignore_ascii_case("status") && !text.eq_ignore_ascii_case("OK"))
        {
            result.other.insert(table.to_owned());
        }
    };
    for line in stdout.lines() {
        let mut cols = line.trim_end_matches('\r').splitn(4, '\t');
        let (Some(name), Some(_op), Some(kind), Some(text)) =
            (cols.next(), cols.next(), cols.next(), cols.next())
        else {
            continue;
        };
        // The server echoes the name as the statement gave it.
        let table = match (name.get(..prefix.len()), name.get(prefix.len()..)) {
            (Some(head), Some(rest)) if head == prefix => rest,
            _ => continue,
        };
        if tables.iter().any(|t| t == table) {
            file(table, kind, text);
        }
    }
    static AT_LINE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let at_line = AT_LINE.get_or_init(|| {
        regex::Regex::new(r"^ERROR \d+ \([^)]*\) at line (\d+): (.*)$").expect("static regex")
    });
    for line in stderr.lines() {
        if let Some(c) = at_line.captures(line.trim_end_matches('\r')) {
            let index: usize = c[1].parse().unwrap_or(0);
            if let Some(table) = index.checked_sub(1).and_then(|i| tables.get(i)) {
                file(table, "error", &c[2]);
            }
        }
    }
    let needs = result.needs_rebuild.clone();
    result.other.retain(|t| !needs.contains(t));
    result
}

/// `` `name` `` with backticks doubled, for an identifier in SQL.
pub(crate) fn quote_identifier(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// `text` as a utf8mb4 string from its UTF-8 bytes in hex, so no quoting or
/// escaping can go wrong whatever the name holds.
fn utf8_literal(text: &str) -> String {
    format!("CONVERT(X'{}' USING utf8mb4)", hex::encode(text.as_bytes()))
}

pub(crate) const MIN_MARGIN: u64 = 64 * 1024 * 1024;

/// Room needed to rebuild tables of these sizes: `ALTER … FORCE` writes a
/// full copy of each before dropping the old one, and a shared tablespace
/// doesn't give the old space back, so all of them plus a margin.
/// `sizes` holds `None` for a table the server couldn't size; then
/// `folder_size` (the database folder on disk) stands in as an upper bound.
/// `Err` says why the rebuild must not start.
pub(crate) fn space_needed(
    sizes: &[(String, Option<u64>)],
    folder_size: Option<u64>,
    free: Option<u64>,
) -> std::result::Result<u64, String> {
    let known: u64 = sizes.iter().filter_map(|(_, s)| *s).sum();
    let unknown: Vec<&str> = sizes
        .iter()
        .filter(|(_, s)| s.is_none())
        .map(|(t, _)| t.as_str())
        .collect();
    let tables = if unknown.is_empty() {
        known
    } else {
        match folder_size {
            Some(folder) => folder.max(known),
            None => {
                return Err(format!(
                    "the size of {} couldn't be read, so it isn't known whether the drive has room for a copy",
                    unknown.join(", ")
                ))
            }
        }
    };
    let needed = tables.saturating_add((tables / 10).max(MIN_MARGIN));
    match free {
        None => Err("the free space on the data drive couldn't be read".into()),
        Some(free) if free < needed => Err(format!(
            "rebuilding needs about {} MB free on the data drive for a copy of the tables, and {} MB is free",
            needed.div_ceil(1024 * 1024),
            free / (1024 * 1024)
        )),
        Some(_) => Ok(needed),
    }
}

/// Runs a client to the end (or a cancel), without the short client timeout
/// (an `ALTER` on a big table can take a while), feeding it `input` on
/// standard input. SQL goes there rather than on the command line: Windows
/// hands a console program's arguments over in the ANSI code page, so an
/// accented name in `-e` reaches the server as an invalid utf8mb4 string.
pub(crate) fn run_cancellable(
    mut command: Command,
    input: &str,
) -> Result<(ExitStatus, String, String)> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    if let Some(mut stdin) = child.stdin.take() {
        let bytes = input.as_bytes().to_vec();
        // Written from its own thread so a full output pipe can't deadlock it.
        std::thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
        });
    }
    let stdout = crate::platform::drain_pipe(child.stdout.take());
    let stderr = crate::platform::drain_pipe(child.stderr.take());
    let status = crate::jobs::wait_cancellable(&mut child)?;
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    Ok((
        status,
        text(stdout.recv().unwrap_or_default()),
        text(stderr.recv().unwrap_or_default()),
    ))
}

/// The server-facing half of a rebuild, so the order of steps can be tested
/// without a server.
pub(crate) trait RebuildServer {
    /// Refuses unless the server on the port is the install's own.
    fn require_target(&self) -> Result<()>;
    /// Read-only `CHECK TABLE … FOR UPGRADE` over every table of the database.
    fn check_upgrade(&self, database: &str) -> Result<UpgradeCheck>;
    /// Sizes of these tables as the server reports them.
    fn table_sizes(&self, database: &str, tables: &[String]) -> Vec<(String, Option<u64>)>;
    /// The database's folder size on disk, when it can be found.
    fn folder_size(&self, database: &str) -> Option<u64>;
    fn free_space(&self) -> Option<u64>;
    /// `ALTER TABLE db.t FORCE`. `Err` text is the server's.
    fn alter_force(&self, database: &str, table: &str) -> std::result::Result<(), String>;
}

/// Finds every table needing a rebuild, checks there's room, rebuilds them
/// one at a time (cancellable between tables, stopping at the first failure)
/// and checks again.
pub(crate) fn rebuild_with(server: &dyn RebuildServer, database: &str) -> Result<RebuildOutcome> {
    if database.starts_with('-') {
        return Err(MigrateError::GateBlocked(format!(
            "database name {database:?} starts with '-'; rebuild its tables by hand"
        )));
    }
    server.require_target()?;
    crate::jobs::report_progress(&format!("Finding tables to rebuild in {database}"));
    let found = server.check_upgrade(database)?;
    let tables: Vec<String> = found.needs_rebuild.iter().cloned().collect();
    if tables.is_empty() {
        return Ok(RebuildOutcome::default());
    }
    let sizes = server.table_sizes(database, &tables);
    let folder = if sizes.iter().any(|(_, s)| s.is_none()) {
        server.folder_size(database)
    } else {
        None
    };
    space_needed(&sizes, folder, server.free_space()).map_err(|why| {
        MigrateError::GateBlocked(format!(
            "{database} wasn't rebuilt: {why}. Nothing was changed"
        ))
    })?;

    let mut outcome = RebuildOutcome::default();
    // The scan above was read-only; check again right before the first change.
    server.require_target()?;
    for (index, table) in tables.iter().enumerate() {
        if crate::jobs::check_cancelled().is_err() {
            // Cancelled between tables: report what was done, check nothing more.
            outcome.not_attempted = tables[index..].to_vec();
            return Ok(outcome);
        }
        crate::jobs::report_progress(&format!(
            "Rebuilding {database}.{table} ({} of {})",
            index + 1,
            tables.len()
        ));
        match server.alter_force(database, table) {
            Ok(()) => outcome.rebuilt.push(table.clone()),
            Err(why) => {
                outcome.failed = Some((table.clone(), why));
                outcome.not_attempted = tables[index + 1..].to_vec();
                break;
            }
        }
    }
    match server.check_upgrade(database) {
        Ok(after) => outcome.still_needing = after.needs_rebuild.into_iter().collect(),
        Err(e) => outcome.still_needing = vec![format!("(the check afterwards failed: {e})")],
    }
    Ok(outcome)
}

/// The real server: the install's own client programs and data folder.
pub(crate) struct ProductionServer<'a> {
    pub(crate) root: &'a Path,
    pub(crate) password: Option<&'a str>,
    pub(crate) allow_unverified: bool,
}

impl ProductionServer<'_> {
    fn client(
        &self,
        exe: &str,
    ) -> Result<(
        Command,
        Option<crate::production_endpoints::MysqlClientDefaults>,
    )> {
        let mut command = crate::platform::command(self.root.join("mysql").join("bin").join(exe));
        let defaults =
            crate::production_endpoints::configure_client(&mut command, self.root, self.password)?;
        command.arg(crate::mariadb_update::switch::UTF8_CLIENT);
        Ok((command, defaults))
    }

    /// Runs `script` (UTF-8, on standard input) in batch mode.
    fn run_sql(&self, script: &str, extra: &[&str]) -> Result<(ExitStatus, String, String)> {
        let (mut command, _defaults) = self.client("mysql.exe")?;
        command.args(["-N", "-B", "--raw"]).args(extra);
        run_cancellable(command, script)
    }

    /// The database's base tables, names read back as hex so a tab, newline
    /// or accent in one can't split or garble it.
    fn list_tables(&self, database: &str) -> Result<Vec<String>> {
        let script = format!(
            "SELECT HEX(table_name) FROM information_schema.TABLES WHERE table_schema = {} \
             AND table_type = 'BASE TABLE' ORDER BY table_name;\n",
            utf8_literal(database)
        );
        let (status, stdout, stderr) = self.run_sql(&script, &[])?;
        if !status.success() {
            return Err(MigrateError::Other(format!(
                "listing the tables of {database} failed: {}",
                stderr.trim()
            )));
        }
        stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| {
                hex::decode(l)
                    .ok()
                    .and_then(|b| String::from_utf8(b).ok())
                    .ok_or_else(|| {
                        MigrateError::Other(format!("a table name in {database} couldn't be read"))
                    })
            })
            .collect()
    }

    fn data_dir(&self) -> std::path::PathBuf {
        crate::phpmyadmin_update::schema::expected_data_dir(self.root).into()
    }
}

impl RebuildServer for ProductionServer<'_> {
    fn require_target(&self) -> Result<()> {
        super::repair::require_repair_target(self.root, self.password, self.allow_unverified)
    }

    fn check_upgrade(&self, database: &str) -> Result<UpgradeCheck> {
        // The same check `mariadb-check --check-upgrade` sends, without its
        // command line (which can't carry an accented name; see
        // `run_cancellable`). Read-only.
        let tables = self.list_tables(database)?;
        if tables.is_empty() {
            return Ok(UpgradeCheck::default());
        }
        let script: String = tables
            .iter()
            .map(|t| {
                format!(
                    "CHECK TABLE {}.{} FOR UPGRADE;\n",
                    quote_identifier(database),
                    quote_identifier(t)
                )
            })
            .collect();
        // --force: one table the server refuses doesn't stop the others.
        let (_status, stdout, stderr) = self.run_sql(&script, &["--force"])?;
        Ok(parse_check_reply(&stdout, &stderr, database, &tables))
    }

    fn table_sizes(&self, database: &str, tables: &[String]) -> Vec<(String, Option<u64>)> {
        let script = format!(
            "SELECT HEX(table_name), data_length + index_length FROM information_schema.TABLES \
             WHERE table_schema = {};\n",
            utf8_literal(database)
        );
        let reply = match self.run_sql(&script, &[]) {
            Ok((status, stdout, _)) if status.success() => stdout,
            _ => String::new(),
        };
        let reported: Vec<(String, Option<u64>)> = reply
            .lines()
            .filter_map(|l| l.trim_end_matches('\r').split_once('\t'))
            .filter_map(|(name, size)| {
                let name = String::from_utf8(hex::decode(name.trim()).ok()?).ok()?;
                Some((name, size.trim().parse().ok()))
            })
            .collect();
        tables
            .iter()
            .map(|t| {
                let size = reported
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(t))
                    .and_then(|(_, s)| *s);
                (t.clone(), size)
            })
            .collect()
    }

    fn folder_size(&self, database: &str) -> Option<u64> {
        // Only a plain name is its own folder name; others are encoded.
        if database.is_empty()
            || !database
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        {
            return None;
        }
        let folder = self.data_dir().join(database);
        folder.is_dir().then(|| crate::disk::dir_size(&folder))
    }

    fn free_space(&self) -> Option<u64> {
        crate::disk::free_space(&self.data_dir())
    }

    fn alter_force(&self, database: &str, table: &str) -> std::result::Result<(), String> {
        let statement = format!(
            "ALTER TABLE {}.{} FORCE;\n",
            quote_identifier(database),
            quote_identifier(table)
        );
        let (status, _stdout, stderr) = self.run_sql(&statement, &[]).map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(stderr.trim().to_owned())
        }
    }
}

/// Rebuilds every table of `database` on production that needs it.
pub(crate) fn rebuild_database(
    production_root: &Path,
    database: &str,
    password: Option<&str>,
    allow_unverified_server: bool,
) -> Result<RebuildOutcome> {
    rebuild_with(
        &ProductionServer {
            root: production_root,
            password,
            allow_unverified: allow_unverified_server,
        },
        database,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// `CHECK TABLE … FOR UPGRADE` rows as `mysql -N -B --raw` prints them.
    const ROWS: &str = "joomla15.jos_banner\tcheck\tstatus\tOK\n\
joomla15.jos_categories\tcheck\tError\tTable rebuild required. Please do \"ALTER TABLE `joomla15.jos_categories` FORCE\" or dump/reload to fix it!\n\
joomla15.jos_categories\tcheck\tstatus\tOperation failed\n\
joomla15.jos_old\tcheck\terror\tTable upgrade required. Please do \"REPAIR TABLE `jos_old`\" or dump/reload to fix it!\n\
joomla15.jos_users\tcheck\twarning\t1 client is using or hasn't closed the table properly\n\
joomla15.jos_users\tcheck\terror\tCorrupt\n";

    #[test]
    fn the_upgrade_check_finds_every_table_needing_a_rebuild_and_nothing_else() {
        let tables = names(&["jos_banner", "jos_categories", "jos_old", "jos_users"]);
        let found = parse_check_reply(ROWS, "", "joomla15", &tables);
        assert_eq!(
            found.needs_rebuild.into_iter().collect::<Vec<_>>(),
            ["jos_categories", "jos_old"]
        );
        assert_eq!(found.other.into_iter().collect::<Vec<_>>(), ["jos_users"]);
        let clean = "work_db.trip_comments\tcheck\tstatus\tOK\n";
        assert_eq!(
            parse_check_reply(clean, "", "work_db", &names(&["trip_comments"])),
            UpgradeCheck::default()
        );
    }

    #[test]
    fn a_statement_the_server_refused_is_read_from_its_line_number() {
        let tables = names(&["a", "trip_comments", "c"]);
        let stderr = "ERROR 1707 (HY000) at line 2: Table rebuild required. Please do \"ALTER TABLE `work_db`.`trip_comments` FORCE\" or dump/reload to fix it!\r\n\
ERROR 1146 (42S02) at line 3: Table 'work_db.c' doesn't exist\n\
ERROR 2013 (HY000) at line 9: Lost connection\n";
        let found = parse_check_reply("", stderr, "work_db", &tables);
        assert_eq!(
            found.needs_rebuild.into_iter().collect::<Vec<_>>(),
            ["trip_comments"]
        );
        assert_eq!(found.other.into_iter().collect::<Vec<_>>(), ["c"]);
    }

    #[test]
    fn a_row_is_never_credited_to_another_databases_or_an_unlisted_table() {
        let rows = "other.t\tcheck\terror\tTable rebuild required\n\
work_db.ghost\tcheck\terror\tTable rebuild required\n\
work_db.trip_comments\tcheck\tError\tTable rebuild required. Please do \"ALTER TABLE `work_db.trip_comments` FORCE\"\n\
work_db.café.x\tcheck\tstatus\tOK\n";
        let found = parse_check_reply(rows, "", "work_db", &names(&["trip_comments", "café.x"]));
        assert_eq!(
            found.needs_rebuild.into_iter().collect::<Vec<_>>(),
            ["trip_comments"]
        );
        assert!(found.other.is_empty());
    }

    #[test]
    fn identifiers_and_literals_are_escaped() {
        assert_eq!(quote_identifier("a`b"), "`a``b`");
        assert_eq!(quote_identifier("café"), "`café`");
        assert_eq!(utf8_literal("it's"), "CONVERT(X'69742773' USING utf8mb4)");
        assert_eq!(utf8_literal("é"), "CONVERT(X'c3a9' USING utf8mb4)");
    }

    const MB: u64 = 1024 * 1024;

    #[test]
    fn space_is_required_for_a_copy_of_every_table_plus_a_margin() {
        let sizes = vec![
            ("a".to_owned(), Some(500 * MB)),
            ("b".to_owned(), Some(500 * MB)),
        ];
        // 1000 MB of tables + 100 MB margin.
        assert_eq!(space_needed(&sizes, None, Some(2000 * MB)), Ok(1100 * MB));
        let short = space_needed(&sizes, None, Some(1099 * MB)).unwrap_err();
        assert!(
            short.contains("1100 MB") && short.contains("1099 MB"),
            "{short}"
        );
        // Small tables still need the minimum margin.
        let tiny = vec![("t".to_owned(), Some(MB))];
        assert_eq!(
            space_needed(&tiny, None, Some(MIN_MARGIN + MB)),
            Ok(MIN_MARGIN + MB)
        );
        assert!(space_needed(&tiny, None, Some(MIN_MARGIN)).is_err());
        assert!(space_needed(&tiny, None, None)
            .unwrap_err()
            .contains("couldn't be read"));
    }

    #[test]
    fn an_unsized_table_falls_back_to_the_folder_or_refuses() {
        let sizes = vec![("a".to_owned(), Some(10 * MB)), ("b".to_owned(), None)];
        assert_eq!(
            space_needed(&sizes, Some(300 * MB), Some(1000 * MB)),
            Ok(300 * MB + MIN_MARGIN)
        );
        let refused = space_needed(&sizes, None, Some(u64::MAX)).unwrap_err();
        assert!(refused.contains("size of b"), "{refused}");
    }

    struct Fake {
        events: RefCell<Vec<String>>,
        before: Vec<&'static str>,
        after: Vec<&'static str>,
        free: Option<u64>,
        fail_on: Option<&'static str>,
        target_ok: bool,
    }

    impl Fake {
        fn new(before: &[&'static str]) -> Self {
            Self {
                events: RefCell::new(Vec::new()),
                before: before.to_vec(),
                after: vec![],
                free: Some(u64::MAX),
                fail_on: None,
                target_ok: true,
            }
        }
        fn log(&self, e: impl Into<String>) {
            self.events.borrow_mut().push(e.into());
        }
    }

    impl RebuildServer for Fake {
        fn require_target(&self) -> Result<()> {
            self.log("target");
            if self.target_ok {
                Ok(())
            } else {
                Err(MigrateError::GateBlocked("another server".into()))
            }
        }
        fn check_upgrade(&self, _: &str) -> Result<UpgradeCheck> {
            let checks = self
                .events
                .borrow()
                .iter()
                .filter(|e| *e == "check")
                .count();
            self.log("check");
            let list = if checks == 0 {
                &self.before
            } else {
                &self.after
            };
            Ok(UpgradeCheck {
                needs_rebuild: list.iter().map(|s| s.to_string()).collect(),
                other: BTreeSet::new(),
            })
        }
        fn table_sizes(&self, _: &str, tables: &[String]) -> Vec<(String, Option<u64>)> {
            tables.iter().map(|t| (t.clone(), Some(MB))).collect()
        }
        fn folder_size(&self, _: &str) -> Option<u64> {
            None
        }
        fn free_space(&self) -> Option<u64> {
            self.free
        }
        fn alter_force(&self, _: &str, table: &str) -> std::result::Result<(), String> {
            self.log(format!("alter {table}"));
            match self.fail_on {
                Some(t) if t == table => Err("ERROR 1114 (HY000): The table is full".into()),
                _ => Ok(()),
            }
        }
    }

    #[test]
    fn every_table_found_is_rebuilt_after_both_identity_checks() {
        let fake = Fake::new(&["jos_categories", "jos_old"]);
        let outcome = rebuild_with(&fake, "joomla15").unwrap();
        assert!(outcome.done(), "{outcome:?}");
        assert_eq!(outcome.rebuilt, ["jos_categories", "jos_old"]);
        assert_eq!(
            *fake.events.borrow(),
            [
                "target",
                "check",
                "target",
                "alter jos_categories",
                "alter jos_old",
                "check"
            ]
        );
    }

    #[test]
    fn nothing_is_sent_to_another_server_or_with_too_little_space() {
        let mut other = Fake::new(&["t"]);
        other.target_ok = false;
        assert!(rebuild_with(&other, "db").is_err());
        assert_eq!(*other.events.borrow(), ["target"]);

        let mut full = Fake::new(&["t"]);
        full.free = Some(MB);
        let refused = rebuild_with(&full, "db").unwrap_err().to_string();
        assert!(refused.contains("Nothing was changed"), "{refused}");
        assert!(!full.events.borrow().iter().any(|e| e.starts_with("alter")));

        let dash = Fake::new(&["t"]);
        assert!(rebuild_with(&dash, "-x").is_err());
        assert!(dash.events.borrow().is_empty());
    }

    #[test]
    fn the_first_failure_stops_the_rebuild_and_says_what_was_and_wasnt_done() {
        let mut fake = Fake::new(&["a", "b", "c"]);
        fake.fail_on = Some("b");
        fake.after = vec!["b", "c"];
        let outcome = rebuild_with(&fake, "db").unwrap();
        assert!(!outcome.done());
        assert_eq!(outcome.rebuilt, ["a"]);
        assert_eq!(outcome.failed.as_ref().unwrap().0, "b");
        assert_eq!(outcome.not_attempted, ["c"]);
        assert_eq!(outcome.still_needing, ["b", "c"]);
        let detail = outcome.detail();
        assert!(
            detail.contains("rebuilt a")
                && detail.contains("table is full")
                && detail.contains("not reached: c"),
            "{detail}"
        );
        assert!(!fake.events.borrow().contains(&"alter c".to_owned()));
    }

    /// The real server-facing half against a disposable MariaDB: MariaDB
    /// programs copied from a vendor tree and a fresh, tiny data folder on a
    /// loopback port. No real install or data.
    ///
    /// It does NOT produce a genuine error 1707. That needs a table whose
    /// `.frm` an old server wrote in a format this one won't describe, and no
    /// such fixture could be produced here. What it does check, on a real
    /// server: the identity check passes for the fixture's own server,
    /// `--check-upgrade` output for healthy tables parses to nothing to do,
    /// the size query answers, `ALTER TABLE … FORCE` runs on names with a
    /// backtick and an accent and keeps the data, and a database with nothing
    /// to rebuild is left alone. The 1707 recognition and the rebuild order
    /// are covered by the unit tests above.
    #[test]
    #[ignore = "requires XAMPP_TOOLBOX_TEST_VENDOR_ROOT (an extracted XAMPP with mysql\\bin and mysql\\share); disposable loopback database only"]
    fn the_real_server_half_runs_against_a_disposable_mariadb() {
        use std::process::Stdio;
        use std::time::{Duration, Instant};
        let vendor = std::path::PathBuf::from(
            std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT").expect("vendor root"),
        );
        let base =
            std::env::temp_dir().join(format!("xampp-rebuild-{:016x}", rand::random::<u64>()));
        let root = base.join("xampp");
        struct Cleanup(std::path::PathBuf, Option<std::process::Child>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Some(child) = self.1.as_mut() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let mut cleanup = Cleanup(base.clone(), None);
        for relative in ["mysql/bin", "mysql/share"] {
            for entry in walkdir::WalkDir::new(vendor.join(relative)) {
                let entry = entry.unwrap();
                let to = root
                    .join(relative)
                    .join(entry.path().strip_prefix(vendor.join(relative)).unwrap());
                if entry.file_type().is_dir() {
                    std::fs::create_dir_all(&to).unwrap();
                } else {
                    std::fs::copy(entry.path(), to).unwrap();
                }
            }
        }
        let mysql = root.join("mysql");
        let data = mysql.join("data");
        let init = std::process::Command::new(mysql.join("bin/mysql_install_db.exe"))
            .arg(format!("--datadir={}", data.display()))
            .output()
            .unwrap();
        assert!(
            init.status.success(),
            "{}",
            String::from_utf8_lossy(&init.stderr)
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let forward = |p: &Path| p.to_string_lossy().replace('\\', "/");
        let ini = mysql.join("bin/my.ini");
        std::fs::write(
            &ini,
            format!(
                "[client]\nport={port}\n[mysqld]\nport={port}\nbind-address=127.0.0.1\nbasedir=\"{}\"\ndatadir=\"{}\"\n",
                forward(&mysql),
                forward(&data)
            ),
        )
        .unwrap();
        cleanup.1 = Some(
            std::process::Command::new(mysql.join("bin/mysqld.exe"))
                .arg(format!("--defaults-file={}", ini.display()))
                .arg("--console")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(45);
        while crate::ports::is_port_free(port) {
            assert!(Instant::now() < deadline, "fixture server start timed out");
            std::thread::sleep(Duration::from_millis(100));
        }
        // On standard input, like the code under test (see `run_cancellable`).
        let sql = |statement: &str| {
            let mut command = std::process::Command::new(mysql.join("bin/mysql.exe"));
            command.args([
                "--no-defaults",
                "--protocol=tcp",
                "--host=127.0.0.1",
                &format!("--port={port}"),
                "--user=root",
                "--default-character-set=utf8mb4",
                "-N",
                "-B",
            ]);
            let (status, stdout, stderr) = run_cancellable(command, statement).unwrap();
            assert!(status.success(), "{stderr}");
            stdout.trim().to_owned()
        };
        sql("CREATE DATABASE `odd``db`; \
             CREATE TABLE `odd``db`.`t``é` (id INT PRIMARY KEY, price DECIMAL(10,2)) ENGINE=MyISAM; \
             INSERT INTO `odd``db`.`t``é` VALUES (1, 12.50), (2, 7.25); \
             CREATE TABLE `odd``db`.plain (id INT PRIMARY KEY) ENGINE=InnoDB;");

        let server = ProductionServer {
            root: &root,
            password: None,
            allow_unverified: false,
        };
        server
            .require_target()
            .expect("the fixture's own server verifies");
        let check = server.check_upgrade("odd`db").unwrap();
        assert_eq!(
            check,
            UpgradeCheck::default(),
            "healthy tables need nothing"
        );
        let sizes = server.table_sizes("odd`db", &["t`é".to_owned(), "plain".to_owned()]);
        assert!(sizes.iter().all(|(_, s)| s.is_some()), "{sizes:?}");
        assert!(server.free_space().is_some());

        server
            .alter_force("odd`db", "t`é")
            .expect("ALTER … FORCE on awkward names");
        assert_eq!(
            sql("SELECT GROUP_CONCAT(price ORDER BY id) FROM `odd``db`.`t``é`"),
            "12.50,7.25",
            "the rebuild keeps the data"
        );
        let refused = server.alter_force("odd`db", "missing").unwrap_err();
        assert!(
            refused.contains("1146") || refused.contains("doesn't exist"),
            "{refused}"
        );

        let outcome = rebuild_with(&server, "odd`db").unwrap();
        assert!(outcome.done() && outcome.rebuilt.is_empty(), "{outcome:?}");
        drop(cleanup);
    }

    #[test]
    fn a_database_with_nothing_to_rebuild_changes_nothing() {
        let fake = Fake::new(&[]);
        let outcome = rebuild_with(&fake, "db").unwrap();
        assert!(outcome.done());
        assert_eq!(outcome.detail(), "no table needed a rebuild");
        assert_eq!(*fake.events.borrow(), ["target", "check"]);
    }
}
