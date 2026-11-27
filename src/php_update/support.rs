//! Which PHP release lines are still supported, and the minimum patch
//! release each needs to be clear of known security advisories.
//!
//! This data goes out of date. The built-in table records when it was
//! written, the check report shows that date, and `php-security-minimums.json`
//! in the work folder overrides it line by line without a new build.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::PhpVersion;

const OVERRIDE_FILENAME: &str = "php-security-minimums.json";

/// How many days before end of life the check starts warning.
const END_OF_LIFE_WARNING_DAYS: i64 = 90;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineSupport {
    /// Release line, e.g. `8.2`.
    pub line: String,
    /// Last day of security support (php.net's supported-versions page).
    pub end_of_life: NaiveDate,
    /// Lowest patch release fixing the advisory below, if one is recorded.
    #[serde(default)]
    pub minimum_fixed: Option<String>,
    #[serde(default)]
    pub advisory: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    /// When this entry was written down.
    pub recorded: NaiveDate,
}

const AWS_ADVISORY_URL: &str =
    "https://docs.aws.amazon.com/lightsail/latest/userguide/amazon-lightsail-update-php-security-vulnerabilities.html";
const OCTOBER_2026_ADVISORY: &str = "CVE-2026-109618, CVE-2026-109619 (October 2026)";

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid built-in date")
}

/// End-of-life dates from php.net (8.1 onward extended by the 2024 release
/// cycle RFC); minimums from the October 2026 advisory as listed by AWS.
/// Recorded 2026-10-30.
pub fn builtin_support() -> Vec<LineSupport> {
    let recorded = date(2026, 10, 30);
    let line = |line: &str, eol: NaiveDate, minimum: Option<&str>| LineSupport {
        line: line.into(),
        end_of_life: eol,
        minimum_fixed: minimum.map(str::to_string),
        advisory: minimum.map(|_| OCTOBER_2026_ADVISORY.to_string()),
        source_url: minimum.map(|_| AWS_ADVISORY_URL.to_string()),
        recorded,
    };
    vec![
        line("7.4", date(2022, 11, 28), None),
        line("8.0", date(2023, 11, 26), None),
        line("8.1", date(2025, 12, 31), None),
        line("8.2", date(2026, 12, 31), Some("8.2.35")),
        line("8.3", date(2027, 12, 31), Some("8.3.36")),
        line("8.4", date(2028, 12, 31), Some("8.4.27")),
        line("8.5", date(2029, 12, 31), Some("8.5.12")),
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
pub enum SecurityStatus {
    /// The line gets no more security fixes.
    EndOfLife { line: String, ended: NaiveDate },
    /// Older than the advisory's fixed release for this line.
    BelowMinimum {
        minimum: String,
        advisory: Option<String>,
        source_url: Option<String>,
        recorded: NaiveDate,
        end_of_life: NaiveDate,
    },
    /// At or above every recorded minimum, as of `recorded`. Nothing newer is
    /// known to this table, so this is not a claim the version is safe today.
    UpToDateAsOf {
        recorded: NaiveDate,
        end_of_life: NaiveDate,
    },
    /// The line isn't in the table (newer than this build knows about).
    UnknownLine { line: String },
}

impl SecurityStatus {
    /// End of life is close enough to plan a line change.
    pub fn end_of_life_soon(&self, today: NaiveDate) -> Option<NaiveDate> {
        let eol = match self {
            Self::BelowMinimum { end_of_life, .. } | Self::UpToDateAsOf { end_of_life, .. } => {
                *end_of_life
            }
            _ => return None,
        };
        ((eol - today).num_days() <= END_OF_LIFE_WARNING_DAYS).then_some(eol)
    }
}

/// One sentence for places that only flag the problem (the audit, the mode
/// chooser): `None` when the version is up to date and not near end of life.
pub fn security_note(version: &PhpVersion, work_root: &Path, today: NaiveDate) -> Option<String> {
    let status = assess(version, &load_support(work_root), today);
    match &status {
        SecurityStatus::EndOfLife { line, ended } => Some(format!(
            "PHP {version} is end of life: PHP {line} stopped getting security fixes on {ended}."
        )),
        SecurityStatus::BelowMinimum { minimum, .. } => Some(format!(
            "PHP {version} is below {minimum}, the first release with the October 2026 security fixes."
        )),
        _ => status.end_of_life_soon(today).map(|eol| {
            format!(
                "PHP {} stops getting security fixes on {eol}.",
                version.line()
            )
        }),
    }
}

pub fn assess(version: &PhpVersion, table: &[LineSupport], today: NaiveDate) -> SecurityStatus {
    let line = version.line();
    let Some(entry) = table.iter().find(|e| e.line == line) else {
        return SecurityStatus::UnknownLine { line };
    };
    if today > entry.end_of_life {
        return SecurityStatus::EndOfLife {
            line,
            ended: entry.end_of_life,
        };
    }
    if let Some(minimum) = entry.minimum_fixed.as_deref().and_then(PhpVersion::parse) {
        if *version < minimum {
            return SecurityStatus::BelowMinimum {
                minimum: minimum.to_string(),
                advisory: entry.advisory.clone(),
                source_url: entry.source_url.clone(),
                recorded: entry.recorded,
                end_of_life: entry.end_of_life,
            };
        }
    }
    SecurityStatus::UpToDateAsOf {
        recorded: entry.recorded,
        end_of_life: entry.end_of_life,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> PhpVersion {
        PhpVersion::parse(s).unwrap()
    }

    #[test]
    fn xampp_8_2_12_is_below_the_october_2026_minimum() {
        let status = assess(&v("8.2.12"), &builtin_support(), date(2026, 10, 30));
        match status {
            SecurityStatus::BelowMinimum { minimum, .. } => assert_eq!(minimum, "8.2.35"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_minimum_and_rebuilds_of_it_pass() {
        let table = builtin_support();
        let today = date(2026, 10, 30);
        assert!(matches!(
            assess(&v("8.2.35"), &table, today),
            SecurityStatus::UpToDateAsOf { .. }
        ));
        assert!(matches!(
            assess(&v("8.2.35-1"), &table, today),
            SecurityStatus::UpToDateAsOf { .. }
        ));
        assert!(matches!(
            assess(&v("8.4.27-1"), &table, today),
            SecurityStatus::UpToDateAsOf { .. }
        ));
    }

    #[test]
    fn end_of_life_lines_and_unknown_lines() {
        let table = builtin_support();
        let today = date(2026, 10, 30);
        assert!(matches!(
            assess(&v("8.1.34"), &table, today),
            SecurityStatus::EndOfLife { .. }
        ));
        assert!(matches!(
            assess(&v("7.4.33"), &table, today),
            SecurityStatus::EndOfLife { .. }
        ));
        assert!(matches!(
            assess(&v("8.9.0"), &table, today),
            SecurityStatus::UnknownLine { .. }
        ));
        // 8.2 is supported until the end of 2026, then end of life.
        assert!(matches!(
            assess(&v("8.2.35"), &table, date(2027, 1, 1)),
            SecurityStatus::EndOfLife { .. }
        ));
    }

    #[test]
    fn warns_within_ninety_days_of_end_of_life() {
        let table = builtin_support();
        let status = assess(&v("8.2.35"), &table, date(2026, 10, 30));
        assert_eq!(
            status.end_of_life_soon(date(2026, 10, 30)),
            Some(date(2026, 12, 31))
        );
        let status = assess(&v("8.3.36"), &table, date(2026, 10, 30));
        assert_eq!(status.end_of_life_soon(date(2026, 10, 30)), None);
    }

    #[test]
    fn security_note_flags_old_end_of_life_and_soon_to_end() {
        let work = std::env::temp_dir().join("xampp-toolbox-test-php-note-no-override");
        let today = date(2026, 10, 30);
        let note = security_note(&v("8.2.12"), &work, today).unwrap();
        assert!(note.contains("below 8.2.35"), "{note}");
        let note = security_note(&v("8.1.34"), &work, today).unwrap();
        assert!(note.contains("end of life"), "{note}");
        let note = security_note(&v("8.2.35"), &work, today).unwrap();
        assert!(note.contains("2026-12-31"), "{note}");
        assert_eq!(security_note(&v("8.4.27"), &work, today), None);
    }

    #[test]
    fn work_folder_override_replaces_a_line() {
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-php-support-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            support_override_path(&work),
            r#"[{"line":"8.2","end_of_life":"2026-12-31","minimum_fixed":"8.2.40","recorded":"2026-11-15"}]"#,
        )
        .unwrap();
        let table = load_support(&work);
        let entry = table.iter().find(|e| e.line == "8.2").unwrap();
        assert_eq!(entry.minimum_fixed.as_deref(), Some("8.2.40"));
        assert_eq!(table.len(), builtin_support().len());
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn a_damaged_override_is_reported_and_left_alone() {
        let work = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-php-support-damaged-{:016x}",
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
