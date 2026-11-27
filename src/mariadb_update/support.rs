//! Which MariaDB release lines are still supported, and until when.
//!
//! Only long-term lines are listed; rolling, RC and preview lines are never
//! offered. The table records when it was written, the check shows that date,
//! and `mariadb-support.json` in the work folder overrides it line by line
//! without a new build.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::MariaDbVersion;

const OVERRIDE_FILENAME: &str = "mariadb-support.json";

/// How many days before end of life the check starts warning.
const END_OF_LIFE_WARNING_DAYS: i64 = 90;

/// The line offered first (plan Q1): the smallest behaviour change from 10.4.
pub const DEFAULT_TARGET_LINE: &str = "10.11";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineSupport {
    /// Release line, e.g. `10.11`.
    pub line: String,
    pub end_of_life: NaiveDate,
    #[serde(default)]
    pub source_url: Option<String>,
    /// When this entry was written down.
    pub recorded: NaiveDate,
}

const REST_API_URL: &str = "https://downloads.mariadb.org/rest-api/mariadb/";
/// mariadb.org's API no longer lists lines that have ended.
const ENDED_LINES_URL: &str = "https://endoflife.date/mariadb";

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid built-in date")
}

/// Supported lines from mariadb.org's REST API; ended lines from
/// endoflife.date. Recorded 2026-10-31. Where the two disagree (11.8)
/// mariadb.org wins.
pub fn builtin_support() -> Vec<LineSupport> {
    let recorded = date(2026, 10, 31);
    let line = |line: &str, eol: NaiveDate, url: &str| LineSupport {
        line: line.into(),
        end_of_life: eol,
        source_url: Some(url.into()),
        recorded,
    };
    vec![
        line("10.3", date(2023, 5, 25), ENDED_LINES_URL),
        line("10.4", date(2024, 6, 18), ENDED_LINES_URL),
        line("10.5", date(2025, 6, 24), ENDED_LINES_URL),
        line("10.6", date(2026, 7, 6), REST_API_URL),
        line("10.11", date(2028, 2, 16), REST_API_URL),
        line("11.4", date(2029, 5, 29), REST_API_URL),
        line("11.8", date(2030, 2, 13), REST_API_URL),
        line("12.3", date(2029, 6, 12), REST_API_URL),
    ]
}

pub fn support_override_path(work_root: &Path) -> PathBuf {
    work_root.join(OVERRIDE_FILENAME)
}

/// Why the work folder's override file can't be used, or `None` when it
/// doesn't exist or parses. The built-in table is used instead and the file is
/// left as it is.
pub fn override_problem(work_root: &Path) -> Option<String> {
    let path = support_override_path(work_root);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(override_message(&path, &e.to_string())),
    };
    match serde_json::from_str::<Vec<LineSupport>>(&text) {
        Ok(_) => None,
        Err(e) => Some(override_message(&path, &e.to_string())),
    }
}

fn override_message(path: &Path, error: &str) -> String {
    let recorded = builtin_support()
        .iter()
        .map(|e| e.recorded)
        .max()
        .map(|d| d.to_string())
        .unwrap_or_default();
    format!(
        "{} can't be read ({error}); the built-in table recorded {recorded} was used instead, and the file was left as it is. Fix it or move it aside.",
        path.display()
    )
}

/// Built-in table with any entries from the work folder's override file
/// replacing the built-in entry for the same line. An unreadable override
/// file is ignored rather than failing the check; [`override_problem`] says
/// so for the report.
pub fn load_support(work_root: &Path) -> Vec<LineSupport> {
    let mut table = builtin_support();
    let overrides: Vec<LineSupport> = std::fs::read_to_string(support_override_path(work_root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    for entry in overrides {
        match table.iter_mut().find(|e| e.line == entry.line) {
            Some(existing) => *existing = entry,
            None => table.push(entry),
        }
    }
    table
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SupportStatus {
    EndOfLife {
        line: String,
        ended: NaiveDate,
    },
    Supported {
        line: String,
        end_of_life: NaiveDate,
        recorded: NaiveDate,
    },
    /// Not in the table: a rolling/preview line, or newer than this build.
    UnknownLine {
        line: String,
    },
}

impl SupportStatus {
    pub fn end_of_life_soon(&self, today: NaiveDate) -> Option<NaiveDate> {
        match self {
            Self::Supported { end_of_life, .. }
                if (*end_of_life - today).num_days() <= END_OF_LIFE_WARNING_DAYS =>
            {
                Some(*end_of_life)
            }
            _ => None,
        }
    }
}

pub fn assess(version: &MariaDbVersion, table: &[LineSupport], today: NaiveDate) -> SupportStatus {
    let line = version.line();
    match table.iter().find(|e| e.line == line) {
        None => SupportStatus::UnknownLine { line },
        Some(entry) if today > entry.end_of_life => SupportStatus::EndOfLife {
            line,
            ended: entry.end_of_life,
        },
        Some(entry) => SupportStatus::Supported {
            line,
            end_of_life: entry.end_of_life,
            recorded: entry.recorded,
        },
    }
}

/// One sentence for places that only flag the problem (the audit): `None` when
/// the line is supported and not near its end.
pub fn support_note(
    version: &MariaDbVersion,
    work_root: &Path,
    today: NaiveDate,
) -> Option<String> {
    match assess(version, &load_support(work_root), today) {
        SupportStatus::EndOfLife { line, ended } => Some(format!(
            "MariaDB {version} is end of life: MariaDB {line} stopped getting security fixes on {ended}."
        )),
        status => status
            .end_of_life_soon(today)
            .map(|eol| format!("MariaDB {} stops getting security fixes on {eol}.", version.line())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetLine {
    pub line: String,
    pub end_of_life: NaiveDate,
    /// Offered first (plan Q1).
    pub default: bool,
    /// More than one line ahead of the installed one (plan §4.1: needs a
    /// second confirmation).
    pub skips_lines: bool,
}

/// Supported lines newer than the installed one, oldest first. Downgrades and
/// sideways moves to an older line are never offered.
pub fn target_lines(
    installed: &MariaDbVersion,
    table: &[LineSupport],
    today: NaiveDate,
) -> Vec<TargetLine> {
    let key = |line: &str| -> Option<(u32, u32)> {
        let (major, minor) = line.split_once('.')?;
        Some((major.parse().ok()?, minor.parse().ok()?))
    };
    let current = (installed.major, installed.minor);
    let mut lines: Vec<_> = table
        .iter()
        .filter_map(|e| Some((key(&e.line)?, e)))
        .filter(|(k, e)| *k > current && today <= e.end_of_life)
        .collect();
    lines.sort_by_key(|(k, _)| *k);
    let has_default = lines.iter().any(|(_, e)| e.line == DEFAULT_TARGET_LINE);
    lines
        .iter()
        .enumerate()
        .map(|(i, (_, e))| TargetLine {
            line: e.line.clone(),
            end_of_life: e.end_of_life,
            default: if has_default {
                e.line == DEFAULT_TARGET_LINE
            } else {
                i == 0
            },
            skips_lines: i > 0,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> MariaDbVersion {
        MariaDbVersion::parse_release(s).unwrap()
    }
    const TODAY: (i32, u32, u32) = (2026, 10, 31);
    fn today() -> NaiveDate {
        date(TODAY.0, TODAY.1, TODAY.2)
    }

    #[test]
    fn xampp_10_4_is_end_of_life() {
        let status = assess(&v("10.4.32"), &builtin_support(), today());
        assert_eq!(
            status,
            SupportStatus::EndOfLife {
                line: "10.4".into(),
                ended: date(2024, 6, 18)
            }
        );
        assert!(
            support_note(&v("10.4.32"), Path::new("no-such-work-folder"), today())
                .unwrap()
                .contains("end of life")
        );
    }

    #[test]
    fn supported_unknown_and_ending_soon() {
        let table = builtin_support();
        assert!(matches!(
            assess(&v("11.8.9"), &table, today()),
            SupportStatus::Supported { .. }
        ));
        assert!(matches!(
            assess(&v("13.0.1"), &table, today()),
            SupportStatus::UnknownLine { .. }
        ));
        let status = assess(&v("10.11.19"), &table, date(2027, 12, 1));
        assert_eq!(
            status.end_of_life_soon(date(2027, 12, 1)),
            Some(date(2028, 2, 16))
        );
        assert_eq!(
            assess(&v("10.11.19"), &table, today()).end_of_life_soon(today()),
            None
        );
        assert!(support_note(&v("12.3.3"), Path::new("no-such-work-folder"), today()).is_none());
    }

    #[test]
    fn targets_are_newer_supported_lines_with_10_11_first_choice() {
        let targets = target_lines(&v("10.4.32"), &builtin_support(), today());
        let lines: Vec<_> = targets.iter().map(|t| t.line.as_str()).collect();
        assert_eq!(
            lines,
            ["10.11", "11.4", "11.8", "12.3"],
            "10.6 ended in July 2026"
        );
        assert!(targets[0].default && !targets[0].skips_lines);
        assert!(targets[1..].iter().all(|t| !t.default && t.skips_lines));
        let from_11_4 = target_lines(&v("11.4.13"), &builtin_support(), today());
        assert_eq!(
            from_11_4
                .iter()
                .map(|t| t.line.as_str())
                .collect::<Vec<_>>(),
            ["11.8", "12.3"]
        );
        assert!(
            from_11_4[0].default,
            "without 10.11 the nearest line is the default"
        );
        assert!(target_lines(&v("12.3.3"), &builtin_support(), today()).is_empty());
    }

    #[test]
    fn work_folder_override_replaces_a_line() {
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-mariadb-support-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            support_override_path(&work),
            r#"[{"line":"10.11","end_of_life":"2028-06-01","recorded":"2027-01-10"},{"line":"13.4","end_of_life":"2031-01-01","recorded":"2027-01-10"}]"#,
        )
        .unwrap();
        let table = load_support(&work);
        assert_eq!(
            table
                .iter()
                .find(|e| e.line == "10.11")
                .unwrap()
                .end_of_life,
            date(2028, 6, 1)
        );
        assert_eq!(table.len(), builtin_support().len() + 1);
        assert_eq!(target_lines(&v("12.3.3"), &table, today()).len(), 1);
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn a_damaged_override_is_reported_and_left_alone() {
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-mariadb-support-damaged-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&work).unwrap();
        assert_eq!(override_problem(&work), None, "a missing file is fine");
        let bad = b"[{\"line\":\"8.2\",},]";
        std::fs::write(support_override_path(&work), bad).unwrap();
        let problem = override_problem(&work).expect("damaged file is reported");
        assert!(
            problem.contains(OVERRIDE_FILENAME)
                && problem.contains("built-in table recorded")
                && problem.contains("left as it is"),
            "{problem}"
        );
        assert_eq!(load_support(&work), builtin_support());
        assert_eq!(std::fs::read(support_override_path(&work)).unwrap(), bad);
        let _ = std::fs::remove_dir_all(&work);
    }
}
