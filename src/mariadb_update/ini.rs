//! `my.ini` for the new server (plan §5.3).
//!
//! The install's `my.ini` is carried over byte for byte (its paths are right
//! once the new folder is called `mysql`), then:
//!
//! 1. options the new server rejects or has removed are commented out, and
//!    abbreviated names (`key_buffer`) get their full name, found by running
//!    the new `mysqld --help --verbose` until it's clean (M0: removed options
//!    only warn, unknown ones fail with exit 7);
//! 2. defaults the new server changed (character set, collation, `sql_mode`,
//!    snapshot isolation) are pinned to the old server's values where
//!    `my.ini` doesn't set them, so existing sites and dumps keep working.
//!
//! Every `--help --verbose` run uses a copy pointed at an empty scratch data
//! folder: the server reads `mysql.plugin` from its data folder even for
//! `--help`, and must never open the install's live data.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::php_update::prepare::{dir_reference_forms, rewrite_dir_references};

const SERVER_GROUPS: &[&str] = &["mysqld", "server", "mariadb", "mariadbd"];
const MAX_PASSES: usize = 25;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// Commented out: the new server rejects it or ignores it.
    Removed,
    /// An abbreviated option name replaced by its full name.
    Renamed,
    /// An old default written down because the new server's differs.
    Pinned,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IniChange {
    pub kind: ChangeKind,
    pub option: String,
    pub detail: String,
}

/// Where a retargeted copy of `my.ini` points.
pub struct Target<'a> {
    /// Replaces `<install>\mysql`.
    pub mysql_dir: &'a Path,
    /// Replaces `<install>\mysql\data`, and is set as `datadir` explicitly.
    pub data_dir: &'a Path,
    /// Replaces `<install>\tmp`.
    pub tmp_dir: &'a Path,
    pub port: u16,
}

/// A copy of the install's `my.ini` pointing at `target`: every path under the
/// install is rewritten, `datadir`, `port` and a loopback `bind-address` are
/// forced, and any active line still naming the install is refused.
pub fn retarget(text: &str, install_root: &Path, target: &Target) -> Result<String> {
    let fwd = |p: &Path| p.display().to_string().replace('\\', "/");
    let mappings = [
        (install_root.join("mysql").join("data"), fwd(target.data_dir)),
        (install_root.join("tmp"), fwd(target.tmp_dir)),
        (install_root.join("mysql"), fwd(target.mysql_dir)),
    ];
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    for (from, to) in &mappings {
        let forms = dir_reference_forms(from);
        for line in &mut lines {
            *line = rewrite_dir_references(line, &forms, to);
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out = set_server_option(&out, "datadir", &format!("\"{}\"", fwd(target.data_dir)));
    out = set_option_everywhere(&out, "port", &target.port.to_string());
    out = set_server_option(&out, "bind-address", "127.0.0.1");
    // References inside a target are fine even when the target is under the
    // install (the current server's own programs, for its baseline run).
    let masked = |line: &str| {
        mappings.iter().fold(line.to_owned(), |l, (_, to)| rewrite_dir_references(&l, &dir_reference_forms(Path::new(to)), "\u{1}"))
    };
    if let Some(line) = out.lines().find(|l| names_dir(&masked(l), install_root)) {
        return Err(MigrateError::GateBlocked(format!(
            "my.ini still names the install after retargeting ({}); a copy must never point at the install's files",
            line.trim()
        )));
    }
    Ok(out)
}

/// Rehearsal copies must not append to a production log named by an absolute path.
pub fn pin_rehearsal_log_error(text: &str, data_dir: &Path) -> String {
    let rel = "mysql_error.log";
    let abs_data = data_dir.to_string_lossy().replace('\\', "/");
    if let Some(line) = server_option(text, "log_error").filter(|l| !l.is_empty()) {
        let path = Path::new(line.trim_matches('"'));
        if path.is_absolute() {
            let norm = path.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
            if !norm.starts_with(&abs_data.to_ascii_lowercase()) {
                return set_server_option(text, "log_error", &format!("\"{rel}\""));
            }
        }
    }
    text.to_owned()
}

/// An active line referring to `dir` or something under it, matched at path
/// boundaries as the rewrite does (`D:\xampp-work` doesn't name `D:\xampp`).
pub(crate) fn names_dir(line: &str, dir: &Path) -> bool {
    is_active(line) && rewrite_dir_references(line, &dir_reference_forms(dir), "\u{0}") != line
}

fn is_active(line: &str) -> bool {
    let t = line.trim_start();
    !(t.is_empty() || t.starts_with('#') || t.starts_with(';'))
}

/// `innodb_log_file_size` → `innodb-log-file-size`; `loose-` dropped.
fn normalize(name: &str) -> String {
    let n = name.trim().trim_start_matches('-').to_ascii_lowercase().replace('_', "-");
    n.strip_prefix("loose-").map(str::to_owned).unwrap_or(n)
}

/// Each line with the server group it's in (`None` outside server groups).
fn with_groups(text: &str) -> Vec<(bool, &str)> {
    let mut server = false;
    text.lines()
        .map(|line| {
            let t = line.trim();
            if t.starts_with('[') {
                server = SERVER_GROUPS.contains(&t.trim_matches(['[', ']']).trim().to_ascii_lowercase().as_str());
            }
            (server && !t.starts_with('['), line)
        })
        .collect()
}

fn option_name(line: &str) -> Option<String> {
    is_active(line).then(|| normalize(line.split('=').next().unwrap_or(line)))
}

/// The active value of `name` in the server groups (last one wins).
pub fn server_option(text: &str, name: &str) -> Option<String> {
    let name = normalize(name);
    with_groups(text)
        .into_iter()
        .filter(|(server, line)| *server && option_name(line).as_deref() == Some(name.as_str()))
        .filter_map(|(_, line)| line.split_once('=').map(|(_, v)| v.split(['#', ';']).next().unwrap_or("").trim().trim_matches(['"', '\'']).to_owned()))
        .next_back()
}

/// Removes active `name` lines from the server groups and adds `name = value`
/// right after the first `[mysqld]`.
fn set_server_option(text: &str, name: &str, value: &str) -> String {
    let key = normalize(name);
    let kept: String = with_groups(text)
        .into_iter()
        .filter(|(server, line)| !(*server && option_name(line).as_deref() == Some(key.as_str())))
        .map(|(_, line)| format!("{line}\n"))
        .collect();
    insert_after_mysqld(&kept, &format!("{name} = {value}\n"))
}

/// `lines` (newline-terminated) right after the first `[mysqld]`, or in a new
/// `[mysqld]` group at the end.
fn insert_after_mysqld(text: &str, lines: &str) -> String {
    let mut out = String::new();
    let mut inserted = false;
    for line in text.lines() {
        out.push_str(line);
        out.push('\n');
        if !inserted && line.trim().eq_ignore_ascii_case("[mysqld]") {
            out.push_str(lines);
            inserted = true;
        }
    }
    if !inserted {
        out.push_str("[mysqld]\n");
        out.push_str(lines);
    }
    out
}

/// Replaces the value of every active `name` line, in any group (`port` in
/// `[client]` too, so tools started with this file reach the same server).
fn set_option_everywhere(text: &str, name: &str, value: &str) -> String {
    let key = normalize(name);
    text.lines()
        .map(|line| match option_name(line) {
            Some(n) if n == key && line.contains('=') => format!("{name} = {value}\n"),
            _ => format!("{line}\n"),
        })
        .collect()
}

/// What one `--help --verbose` run asks to change.
#[derive(Debug, PartialEq, Eq)]
enum Complaint {
    Unknown(String),
    Removed(String),
    Prefix { short: String, full: String },
}

fn quoted(text: &str) -> Vec<&str> {
    text.split('\'').skip(1).step_by(2).collect()
}

fn parse_complaints(stderr: &str) -> Vec<Complaint> {
    let mut out = Vec::new();
    for line in stderr.lines() {
        let q = quoted(line);
        if line.contains("unknown variable") || line.contains("unknown option") {
            if let Some(name) = q.last() {
                out.push(Complaint::Unknown(normalize(name.split('=').next().unwrap_or(name))));
            }
        } else if line.contains("[Warning]") && (line.contains("was removed") || line.contains("is deprecated")) {
            if let Some(name) = q.first() {
                out.push(Complaint::Removed(normalize(name)));
            }
        } else if line.contains("unique option prefix") && q.len() >= 2 {
            out.push(Complaint::Prefix { short: normalize(q[0]), full: q[1].to_owned() });
        }
    }
    out
}

/// Comments out (or renames) the server-group lines a complaint names.
/// Returns `None` when no such line exists, so a complaint about something
/// `my.ini` doesn't set can't loop forever.
fn apply(text: &str, complaint: &Complaint, version: &str, changes: &mut Vec<IniChange>) -> Option<String> {
    let target = match complaint {
        Complaint::Unknown(n) | Complaint::Removed(n) => n,
        Complaint::Prefix { short, .. } => short,
    };
    let mut hit = false;
    let mut out = String::new();
    for (server, line) in with_groups(text) {
        if server && option_name(line).as_deref() == Some(target.as_str()) {
            hit = true;
            match complaint {
                Complaint::Prefix { full, .. } => {
                    let key = line.split('=').next().unwrap_or(line);
                    let indent = &key[..key.len() - key.trim_start().len()];
                    out.push_str(&format!("# xampp-toolbox: renamed from {} for MariaDB {version}\n", key.trim()));
                    match line.split_once('=') {
                        Some((_, rest)) => out.push_str(&format!("{indent}{full} ={rest}\n")),
                        None => out.push_str(&format!("{indent}{full}\n")),
                    }
                    changes.push(IniChange { kind: ChangeKind::Renamed, option: target.clone(), detail: format!("now {full}") });
                }
                _ => {
                    let why = if matches!(complaint, Complaint::Unknown(_)) { "not accepted by" } else { "removed in" };
                    out.push_str(&format!("# xampp-toolbox: {why} MariaDB {version} (was: {})\n", line.trim()));
                    changes.push(IniChange { kind: ChangeKind::Removed, option: target.clone(), detail: format!("{why} MariaDB {version}: {}", line.trim()) });
                }
            }
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    hit.then_some(out)
}

/// `mysqld --defaults-file=<scratch>\my.ini --help --verbose` on a copy of
/// `text` retargeted at an empty scratch data folder. Returns the exit code,
/// stdout and stderr.
pub fn help_run(mysqld: &Path, mysql_dir: &Path, text: &str, install_root: &Path, scratch: &Path) -> Result<(i32, String, String)> {
    let data = scratch.join("data");
    let tmp = scratch.join("tmp");
    std::fs::create_dir_all(&data)?;
    std::fs::create_dir_all(&tmp)?;
    let ini = scratch.join("my.ini");
    let copy = retarget(text, install_root, &Target { mysql_dir, data_dir: &data, tmp_dir: &tmp, port: 1 })?;
    std::fs::write(&ini, copy)?;
    let out = crate::platform::command(mysqld)
        .arg(format!("--defaults-file={}", ini.display()))
        .args(["--help", "--verbose"])
        .current_dir(scratch)
        .output()
        .map_err(|e| MigrateError::ToolMissing(format!("{}: {e}", mysqld.display())))?;
    Ok((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// Effective values from `--help --verbose`'s variable table.
pub fn effective_values(help: &str) -> std::collections::BTreeMap<String, String> {
    let mut values = std::collections::BTreeMap::new();
    let mut in_table = false;
    for line in help.lines() {
        if line.starts_with("Variables (--variable-name=value)") {
            in_table = true;
            continue;
        }
        if !in_table || line.starts_with("---") || line.trim().is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(char::is_whitespace) {
            values.insert(name.to_owned(), value.trim().to_owned());
        }
    }
    values
}

pub struct Prepared {
    pub text: String,
    pub changes: Vec<IniChange>,
}

/// Defaults pinned when `my.ini` leaves them out and the new server's value
/// differs from the old one's. `None` as the old value means the old server
/// didn't have the option; the pinned value is then the one in the tuple.
const PINNED_DEFAULTS: &[(&str, Option<&str>)] = &[
    ("sql-mode", None),
    ("character-set-server", None),
    ("collation-server", None),
    // 11.8 turned this on (M0); 10.x behaved as OFF.
    ("innodb-snapshot-isolation", Some("OFF")),
];

/// The carried-over `my.ini` made acceptable to the new server, with old
/// defaults pinned (module comment). `install_root` is the install whose
/// `my.ini` this is; `old_mysqld`/`old_mysql_dir` its current server and
/// `new_mysqld`/`new_mysql_dir` the extracted release; `scratch` an empty
/// work folder.
pub fn prepare(
    text: &str,
    install_root: &Path,
    old: (&Path, &Path),
    new: (&Path, &Path),
    version: &str,
    scratch: &Path,
) -> Result<Prepared> {
    let mut changes = Vec::new();
    let mut text = clean(text, install_root, new, version, &scratch.join("new"), &mut changes)?;

    let (code, old_help, old_err) = help_run(old.0, old.1, &text, install_root, &scratch.join("old"))?;
    if code != 0 {
        return Err(MigrateError::GateBlocked(format!("the current MariaDB rejects its own my.ini: {}", last_lines(&old_err))));
    }
    let old_values = effective_values(&old_help);
    let (_, new_help, _) = help_run(new.0, new.1, &text, install_root, &scratch.join("new"))?;
    let new_values = effective_values(&new_help);
    for (name, pinned_if_absent) in PINNED_DEFAULTS {
        if server_option(&text, name).is_some() {
            continue;
        }
        let Some(new_value) = new_values.get(*name) else { continue };
        let old_value = old_values.get(*name).map(String::as_str).or(*pinned_if_absent);
        let Some(old_value) = old_value.filter(|o| !o.eq_ignore_ascii_case(new_value) && !(o.eq_ignore_ascii_case("off") && new_value.eq_ignore_ascii_case("false"))) else { continue };
        let setting = name.replace('-', "_");
        let value = if old_value.contains(',') || old_value.is_empty() { format!("\"{old_value}\"") } else { old_value.to_owned() };
        text = insert_after_mysqld(
            &text,
            &format!("# xampp-toolbox: kept the previous default; MariaDB {version} defaults to {new_value}\n{setting} = {value}\n"),
        );
        changes.push(IniChange { kind: ChangeKind::Pinned, option: setting, detail: format!("{old_value} (MariaDB {version} default: {new_value})") });
    }
    // The pins must pass too.
    let text = clean(&text, install_root, new, version, &scratch.join("new"), &mut changes)?;
    Ok(Prepared { text, changes })
}

fn clean(text: &str, install_root: &Path, new: (&Path, &Path), version: &str, scratch: &Path, changes: &mut Vec<IniChange>) -> Result<String> {
    let mut text = text.to_owned();
    for _ in 0..MAX_PASSES {
        let (code, _, stderr) = help_run(new.0, new.1, &text, install_root, scratch)?;
        let complaints = parse_complaints(&stderr);
        if complaints.is_empty() {
            if code == 0 {
                return Ok(text);
            }
            return Err(MigrateError::GateBlocked(format!("MariaDB {version} rejects this my.ini: {}", last_lines(&stderr))));
        }
        let mut progressed = false;
        for complaint in &complaints {
            if let Some(next) = apply(&text, complaint, version, changes) {
                text = next;
                progressed = true;
            }
        }
        if !progressed {
            if code == 0 {
                return Ok(text);
            }
            return Err(MigrateError::GateBlocked(format!("MariaDB {version} rejects this my.ini: {}", last_lines(&stderr))));
        }
    }
    Err(MigrateError::GateBlocked(format!("my.ini still had complaints from MariaDB {version} after {MAX_PASSES} passes")))
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(3)..].join(" | ")
}

/// For tests and callers that need the scratch layout.
pub fn scratch_dir(work: &Path, name: &str) -> PathBuf {
    work.join("mariadb-ini-check").join(name)
}

#[cfg(test)]
#[path = "ini_tests.rs"]
mod tests;
