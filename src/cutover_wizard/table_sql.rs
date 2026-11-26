//! Table-level SQL against the live server, shared by the rebuild and the
//! repair: the client set up like every other production client, SQL always on
//! standard input, names read back as hex, and one reader for the answers to
//! `CHECK TABLE`, `REPAIR TABLE` and `CHECK TABLE … FOR UPGRADE`.
//!
//! SQL goes on standard input rather than the command line because Windows
//! hands a console program's arguments over in the ANSI code page, so an
//! accented name in `-e` reaches the server as an invalid utf8mb4 string
//! (`ERROR 1300`).

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, ExitStatus};

use crate::error::{MigrateError, Result};

/// `` `name` `` with backticks doubled, for an identifier in SQL.
pub(crate) fn quote_identifier(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// `text` as a utf8mb4 string from its UTF-8 bytes in hex, so no quoting or
/// escaping can go wrong whatever the name holds.
pub(crate) fn utf8_literal(text: &str) -> String {
    format!("CONVERT(X'{}' USING utf8mb4)", hex::encode(text.as_bytes()))
}

/// Runs a client to the end (or a cancel), without the short client timeout
/// (an `ALTER` on a big table can take a while), feeding it `input` on
/// standard input. See the module note for why SQL goes there.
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

/// The install's own client programs, reaching its own server.
pub(crate) struct LiveServer<'a> {
    pub(crate) root: &'a Path,
    pub(crate) password: Option<&'a str>,
}

impl LiveServer<'_> {
    /// A client command for the install's endpoint, and the guard that keeps
    /// its credentials file alive until the command has run.
    pub(crate) fn client(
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
    pub(crate) fn run_sql(
        &self,
        script: &str,
        extra: &[&str],
    ) -> Result<(ExitStatus, String, String)> {
        let (mut command, _defaults) = self.client("mysql.exe")?;
        command.args(["-N", "-B", "--raw"]).args(extra);
        run_cancellable(command, script)
    }

    /// The database's base tables, names read back as hex so a tab, newline
    /// or accent in one can't split or garble it.
    pub(crate) fn list_tables(&self, database: &str) -> Result<Vec<String>> {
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

    /// One `<verb> TABLE db.t<suffix>;` statement per table, one per line, and
    /// the whole script run with `--force` so a table the server refuses
    /// doesn't stop the others. Read the answer with [`parse_table_reply`].
    pub(crate) fn per_table(
        &self,
        verb: &str,
        suffix: &str,
        database: &str,
        tables: &[String],
    ) -> Result<TableReply> {
        let script: String = tables
            .iter()
            .map(|t| {
                format!(
                    "{verb} TABLE {}.{}{suffix};\n",
                    quote_identifier(database),
                    quote_identifier(t)
                )
            })
            .collect();
        let (_status, stdout, stderr) = self.run_sql(&script, &["--force"])?;
        Ok(parse_table_reply(&stdout, &stderr, database, tables))
    }
}

/// What the server said about one table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TableVerdict {
    /// A status row saying OK, and no error row.
    Ok,
    /// The server says the table must be rebuilt (or upgraded).
    NeedsRebuild,
    /// Anything else, with the server's own words.
    Problem(String),
}

impl TableVerdict {
    pub(crate) fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }
}

/// The answers to a script of per-table statements.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TableReply {
    /// One verdict for each table that was answered.
    pub(crate) verdicts: BTreeMap<String, TableVerdict>,
    /// Tables with no answer at all: neither a result row naming them nor an
    /// `ERROR … at line N` for their statement. They were never checked.
    pub(crate) unanswered: Vec<String>,
    /// Why the run was cut short, when it was (a lost connection, or a
    /// connection that never came up).
    pub(crate) cut_short: Option<String>,
}

impl TableReply {
    /// `Err` text naming what wasn't answered, or `Ok` when every table was.
    pub(crate) fn ensure_complete(&self) -> std::result::Result<(), String> {
        if self.unanswered.is_empty() {
            return Ok(());
        }
        let cut = self
            .cut_short
            .as_deref()
            .map(|why| format!(" ({why})"))
            .unwrap_or_default();
        Err(format!(
            "the check didn't finish: no answer for {}{cut}",
            self.unanswered.join(", ")
        ))
    }
}

pub(crate) fn says_rebuild(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("rebuild required")
        || t.contains("upgrade required")
        || (t.contains("alter table") && t.contains("force"))
}

/// A status row's text that means the table is fine.
fn is_ok_status(text: &str) -> bool {
    let t = text.trim();
    t.eq_ignore_ascii_case("OK") || t.eq_ignore_ascii_case("Table is already up to date")
}

/// Reads the reply to a script of per-table admin statements (`CHECK TABLE`,
/// `REPAIR TABLE`, `CHECK TABLE … FOR UPGRADE`), one per line, for `tables` in
/// that order. `stdout` holds the result rows (`db.table`, operation, type,
/// text, tab-separated); a statement the server refused outright shows only on
/// `stderr`, as `ERROR … at line N: …`, and line N is `tables[N - 1]`.
///
/// A table is [`TableVerdict::Ok`] only with a status row saying OK and no
/// error row. A stderr `ERROR` with no `at line`, or a client error code
/// (2000 to 2999: `2013` lost connection, `2006` gone away, `2002` can't
/// connect), means the run was cut short: every table at or after that line,
/// or all of them, got no answer, and the reply says so rather than leaving
/// them out.
pub(crate) fn parse_table_reply(
    stdout: &str,
    stderr: &str,
    database: &str,
    tables: &[String],
) -> TableReply {
    static ERROR_LINE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let error_line = ERROR_LINE.get_or_init(|| {
        regex::Regex::new(r"^ERROR (\d+) \([^)]*\)(?: at line (\d+))?: (.*)$")
            .expect("static regex")
    });
    // Rows per table: (type, text).
    let mut rows: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
    let prefix = format!("{database}.");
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
        if let Some(listed) = tables.iter().find(|t| t.as_str() == table) {
            rows.entry(listed.as_str())
                .or_default()
                .push((kind.to_ascii_lowercase(), text.to_owned()));
        }
    }

    let mut refused: BTreeMap<&str, String> = BTreeMap::new();
    // The first table with no answer because the run stopped; `Some(0)` when
    // it never got going.
    let mut cut_at: Option<usize> = None;
    let mut cut_why: Option<String> = None;
    let mut cut = |index: usize, why: String| {
        if cut_at.is_none_or(|at| index < at) {
            cut_at = Some(index);
        }
        cut_why.get_or_insert(why);
    };
    for line in stderr.lines().map(|l| l.trim_end_matches('\r')) {
        if let Some(c) = error_line.captures(line) {
            let code: u32 = c[1].parse().unwrap_or(0);
            let at_line: Option<usize> = c.get(2).and_then(|m| m.as_str().parse().ok());
            let text = c[3].to_owned();
            match at_line {
                None => cut(0, format!("ERROR {code}: {text}")),
                Some(n) if (2000..3000).contains(&code) => cut(
                    n.saturating_sub(1),
                    format!("ERROR {code} at line {n}: {text}"),
                ),
                Some(n) => {
                    if let Some(table) = n.checked_sub(1).and_then(|i| tables.get(i)) {
                        refused.entry(table.as_str()).or_insert(text);
                    }
                }
            }
        } else if line.starts_with("ERROR") {
            // An error in a shape this doesn't know: don't trust the rest.
            cut(0, line.to_owned());
        }
    }

    let mut reply = TableReply {
        cut_short: cut_why,
        ..TableReply::default()
    };
    for (index, table) in tables.iter().enumerate() {
        if cut_at.is_some_and(|at| index >= at) {
            reply.unanswered.push(table.clone());
            continue;
        }
        let table_rows = rows.get(table.as_str());
        let verdict = if let Some(why) = refused.get(table.as_str()) {
            Some(if says_rebuild(why) {
                TableVerdict::NeedsRebuild
            } else {
                TableVerdict::Problem(why.clone())
            })
        } else {
            table_rows.map(|r| judge_rows(r))
        };
        match verdict {
            Some(v) => {
                reply.verdicts.insert(table.clone(), v);
            }
            None => reply.unanswered.push(table.clone()),
        }
    }
    reply
}

fn judge_rows(rows: &[(String, String)]) -> TableVerdict {
    if rows.iter().any(|(_, text)| says_rebuild(text)) {
        return TableVerdict::NeedsRebuild;
    }
    if let Some((_, text)) = rows.iter().find(|(kind, _)| kind == "error") {
        return TableVerdict::Problem(text.clone());
    }
    match rows.iter().rev().find(|(kind, _)| kind == "status") {
        Some((_, text)) if is_ok_status(text) => TableVerdict::Ok,
        Some((_, text)) => TableVerdict::Problem(text.clone()),
        None => TableVerdict::Problem("the server gave no status for it".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn identifiers_and_literals_are_escaped() {
        assert_eq!(quote_identifier("a`b"), "`a``b`");
        assert_eq!(quote_identifier("café"), "`café`");
        assert_eq!(utf8_literal("it's"), "CONVERT(X'69742773' USING utf8mb4)");
        assert_eq!(utf8_literal("é"), "CONVERT(X'c3a9' USING utf8mb4)");
    }

    #[test]
    fn three_tables_cut_off_by_a_lost_connection_are_not_reported_as_one() {
        let tables = names(&["a", "b", "c"]);
        let stdout = "db.a\tcheck\tstatus\tOK\n";
        let stderr = "ERROR 2013 (HY000) at line 2: Lost connection to server during query\n";
        let reply = parse_table_reply(stdout, stderr, "db", &tables);
        assert_eq!(reply.verdicts.get("a"), Some(&TableVerdict::Ok));
        assert_eq!(reply.unanswered, ["b", "c"]);
        let why = reply.ensure_complete().unwrap_err();
        assert!(
            why.contains("no answer for b, c") && why.contains("2013"),
            "{why}"
        );
    }

    #[test]
    fn a_connection_that_never_came_up_answers_nothing() {
        let tables = names(&["a", "b"]);
        let stderr = "ERROR 2002 (HY000): Can't connect to MySQL server on '127.0.0.1' (10061)\n";
        let reply = parse_table_reply("", stderr, "db", &tables);
        assert!(reply.verdicts.is_empty());
        assert_eq!(reply.unanswered, ["a", "b"]);
        assert!(reply.ensure_complete().is_err());
    }

    #[test]
    fn a_crashed_myisam_table_is_a_problem_not_ok() {
        let stdout = "db.t\tcheck\twarning\tTable is marked as crashed\n\
db.t\tcheck\terror\tCorrupt\n";
        let reply = parse_table_reply(stdout, "", "db", &names(&["t"]));
        assert_eq!(
            reply.verdicts.get("t"),
            Some(&TableVerdict::Problem("Corrupt".into()))
        );
        assert!(reply.unanswered.is_empty());
    }

    #[test]
    fn only_an_ok_status_without_an_error_row_is_ok() {
        let stdout = "db.a\tcheck\tstatus\tOK\n\
db.b\tcheck\tstatus\tTable is already up to date\n\
db.c\tcheck\twarning\t1 client is using or hasn't closed the table properly\n\
db.c\tcheck\tstatus\tOK\n\
db.d\tcheck\tNote\tsomething\n\
db.e\tcheck\terror\tIncorrect key file\n\
db.e\tcheck\tstatus\tOK\n";
        let tables = names(&["a", "b", "c", "d", "e"]);
        let reply = parse_table_reply(stdout, "", "db", &tables);
        assert!(reply.verdicts["a"].is_ok() && reply.verdicts["b"].is_ok());
        assert!(reply.verdicts["c"].is_ok(), "a warning alone is not damage");
        assert!(matches!(reply.verdicts["d"], TableVerdict::Problem(_)));
        assert!(matches!(reply.verdicts["e"], TableVerdict::Problem(_)));
    }

    #[test]
    fn an_error_without_a_line_number_or_in_an_unknown_shape_cuts_the_run_short() {
        let tables = names(&["a", "b"]);
        let stdout = "db.a\tcheck\tstatus\tOK\n";
        for stderr in [
            "ERROR 1045 (28000): Access denied for user 'root'@'localhost'\n",
            "ERROR: something odd\n",
        ] {
            let reply = parse_table_reply(stdout, stderr, "db", &tables);
            assert_eq!(reply.unanswered, ["a", "b"], "{stderr}");
        }
    }

    #[test]
    fn a_refused_statement_is_read_from_its_line_number() {
        let tables = names(&["a", "b", "c"]);
        let stdout = "db.a\tcheck\tstatus\tOK\n";
        let stderr = "ERROR 1707 (HY000) at line 2: Table rebuild required. Please do \"ALTER TABLE `db`.`b` FORCE\"\r\n\
ERROR 1146 (42S02) at line 3: Table 'db.c' doesn't exist\n";
        let reply = parse_table_reply(stdout, stderr, "db", &tables);
        assert!(reply.unanswered.is_empty());
        assert_eq!(reply.verdicts["b"], TableVerdict::NeedsRebuild);
        assert!(matches!(reply.verdicts["c"], TableVerdict::Problem(_)));
    }
}
