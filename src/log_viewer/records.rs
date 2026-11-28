//! Header parsing and record redaction, shared by bounded snapshots and follow.
use super::sources::SourceId;
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

pub const MAX_RECORD_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Notice,
    Info,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeBasis {
    Utc,
    ExplicitOffset,
    LocalUnresolved,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub id: String,
    pub source: SourceId,
    pub aliases: Vec<SourceId>,
    pub generation: String,
    pub byte_offset: u64,
    pub severity: Severity,
    pub message: String,
    pub time_text: Option<String>,
    pub utc: Option<DateTime<Utc>>,
    pub time_basis: TimeBasis,
    pub truncated: bool,
    pub incomplete: bool,
}

#[derive(Clone)]
pub(super) struct Header {
    pub severity: Severity,
    pub time_text: Option<String>,
    pub utc: Option<DateTime<Utc>>,
    pub time_basis: TimeBasis,
    pub display: Option<String>,
}

impl Header {
    pub fn unknown() -> Self {
        Self {
            severity: Severity::Unknown,
            time_text: None,
            utc: None,
            time_basis: TimeBasis::Unknown,
            display: None,
        }
    }

    fn dated(severity: Severity, stamp: &str, formats: &[&str]) -> Self {
        let mut header = Self::unknown();
        header.severity = severity;
        if stamp.len() > 128 {
            return header;
        }
        let fixed = DateTime::parse_from_rfc3339(stamp)
            .ok()
            .or_else(|| DateTime::parse_from_str(stamp, "%d/%b/%Y:%H:%M:%S %z").ok())
            .or_else(|| DateTime::parse_from_str(stamp, "%d-%b-%Y %H:%M:%S %z").ok());
        if let Some(time) = fixed {
            header.utc = Some(time.with_timezone(&Utc));
            header.time_basis = if stamp.ends_with('Z') {
                TimeBasis::Utc
            } else {
                TimeBasis::ExplicitOffset
            };
            header.time_text = Some(stamp.to_owned());
        } else {
            let utc_stamp = stamp
                .strip_suffix(" UTC")
                .or_else(|| stamp.strip_suffix(" GMT"));
            let local = utc_stamp.unwrap_or(stamp);
            let parsed = formats
                .iter()
                .find_map(|format| NaiveDateTime::parse_from_str(local, format).ok())
                .or_else(|| {
                    let (date, zone) = stamp.rsplit_once(' ')?;
                    if !zone
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '_' | '+' | '-'))
                    {
                        return None;
                    }
                    formats
                        .iter()
                        .find_map(|format| NaiveDateTime::parse_from_str(date, format).ok())
                });
            if let Some(time) = parsed {
                header.time_text = Some(stamp.to_owned());
                if utc_stamp.is_some() {
                    header.utc = Some(Utc.from_utc_datetime(&time));
                    header.time_basis = TimeBasis::Utc;
                } else {
                    header.time_basis = TimeBasis::LocalUnresolved;
                }
            }
        }
        header
    }

    pub fn entry(
        self,
        source: SourceId,
        generation: &str,
        byte_offset: u64,
        raw: &str,
        truncated: bool,
        incomplete: bool,
    ) -> Entry {
        let message = if truncated || incomplete {
            None
        } else {
            clean(self.display.as_deref().unwrap_or(raw))
        };
        let omitted = message.is_none();
        Entry {
            id: format!("{}:{generation}:{byte_offset}", source.as_str()),
            source,
            aliases: vec![source],
            generation: generation.to_owned(),
            byte_offset,
            severity: self.severity,
            message: message.unwrap_or_else(|| {
                if incomplete {
                    "[Incomplete record withheld]".into()
                } else {
                    "[Oversized or damaged record omitted]".into()
                }
            }),
            time_text: self
                .time_text
                .and_then(|text| crate::diagnostics::sanitize_bounded(&text, 128)),
            utc: self.utc,
            time_basis: self.time_basis,
            truncated: truncated || (omitted && !incomplete),
            incomplete,
        }
    }
}

fn level(value: &str) -> Severity {
    match value.to_ascii_lowercase().as_str() {
        "emerg" | "alert" | "crit" | "error" | "fatal" | "panic" | "severe" => Severity::Error,
        "warn" | "warning" => Severity::Warning,
        "notice" | "note" | "deprecated" => Severity::Notice,
        "info" | "system" | "debug" | "trace" | "config" | "fine" | "finer" | "finest"
        | "trace1" | "trace2" | "trace3" | "trace4" | "trace5" | "trace6" | "trace7" | "trace8" => {
            Severity::Info
        }
        _ => Severity::Unknown,
    }
}

pub(super) fn header(source: SourceId, line: &str) -> Option<Header> {
    match source {
        SourceId::ApacheError => {
            static PATTERN: OnceLock<Regex> = OnceLock::new();
            let c = PATTERN.get_or_init(|| Regex::new(r"^\[([^\]]{1,96})\] \[(?:[a-zA-Z0-9_]+:)?(emerg|alert|crit|error|warn|notice|info|debug|trace[1-8])\](?: |$)").unwrap()).captures(line)?;
            Some(Header::dated(
                level(&c[2]),
                &c[1],
                &["%a %b %e %H:%M:%S%.f %Y"],
            ))
        }
        SourceId::ApacheAccess => {
            static PATTERN: OnceLock<Regex> = OnceLock::new();
            let c = PATTERN.get_or_init(|| Regex::new(r#"^\S+ \S+ \S+ \[([^\]]{1,96})\] "[^"]*" ([1-5][0-9]{2}) (?:[0-9]+|-)(?: |$)"#).unwrap()).captures(line)?;
            let severity = match c[2].as_bytes()[0] {
                b'5' => Severity::Error,
                b'4' => Severity::Warning,
                _ => Severity::Info,
            };
            Some(Header::dated(severity, &c[1], &[]))
        }
        SourceId::PhpError => {
            static PATTERN: OnceLock<Regex> = OnceLock::new();
            let c = PATTERN.get_or_init(|| Regex::new(r"^\[([^\]]{1,96})\] PHP (Fatal error|Parse error|Recoverable fatal error|Warning|Notice|Deprecated):").unwrap()).captures(line)?;
            let severity = match &c[2] {
                "Fatal error" | "Parse error" | "Recoverable fatal error" => Severity::Error,
                value => level(value),
            };
            Some(Header::dated(severity, &c[1], &["%d-%b-%Y %H:%M:%S"]))
        }
        SourceId::MariadbError => {
            static PATTERN: OnceLock<Regex> = OnceLock::new();
            let c = PATTERN.get_or_init(|| Regex::new(r"^(\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?(?:Z|[+-]\d{2}:\d{2})?)\s+(?:\d+\s+)?\[([A-Za-z]+)\](?: |$)").unwrap()).captures(line)?;
            Some(Header::dated(
                level(&c[2]),
                &c[1],
                &["%Y-%m-%d %H:%M:%S%.f"],
            ))
        }
        SourceId::TomcatCatalina | SourceId::TomcatLocalhost => {
            static PATTERN: OnceLock<Regex> = OnceLock::new();
            let c = PATTERN.get_or_init(|| Regex::new(r"^(\d{2}-[A-Za-z]{3}-\d{4} \d{2}:\d{2}:\d{2}(?:\.\d{1,9})?) (SEVERE|WARNING|INFO|CONFIG|FINE|FINER|FINEST) \[[^\]]+\]").unwrap()).captures(line)?;
            Some(Header::dated(
                level(&c[2]),
                &c[1],
                &["%d-%b-%Y %H:%M:%S%.f"],
            ))
        }
        SourceId::Mailpit => {
            static PATTERN: OnceLock<Regex> = OnceLock::new();
            let c = PATTERN.get_or_init(|| Regex::new(r#"^time=(?:"([^"]{1,96})"|([^ ]{1,96})) level=(panic|fatal|error|warning|warn|info|debug|trace) msg="#).unwrap()).captures(line)?;
            Some(Header::dated(
                level(&c[3]),
                c.get(1).or_else(|| c.get(2))?.as_str(),
                &["%Y/%m/%d %H:%M:%S"],
            ))
        }
        SourceId::Toolbox => {
            #[derive(Deserialize)]
            struct Event {
                time: String,
                event: String,
                message: String,
            }
            let event: Event = serde_json::from_str(line).ok()?;
            let severity = match event.event.as_str() {
                "panic"
                | "failed"
                | "job_failed"
                | "cli_error"
                | "operation_failed"
                | "frontend_error"
                | "unhandled_rejection" => Severity::Error,
                "warning" | "close_blocked" => Severity::Warning,
                "startup" | "job_started" | "job_finished" | "command_started" | "completed"
                | "cli_start" | "cli_success" => Severity::Info,
                _ => Severity::Unknown,
            };
            let mut header = Header::dated(severity, &event.time, &[]);
            header.display = Some(event.message);
            Some(header)
        }
        _ => None,
    }
}

pub(super) fn continuation(source: SourceId, line: &str) -> bool {
    match source {
        SourceId::TomcatCatalina | SourceId::TomcatLocalhost => {
            line.starts_with([' ', '\t'])
                || line.starts_with("Caused by:")
                || line.starts_with("Suppressed:")
        }
        SourceId::PhpError => {
            line.starts_with([' ', '\t', '#'])
                || line.starts_with("Stack trace:")
                || (line.starts_with('[')
                    && (line.contains("] PHP Stack trace:") || line.contains("] PHP   ")))
        }
        _ => false,
    }
}

/// Strip terminal escapes as text, then apply the existing credential scrubber.
fn clean(raw: &str) -> Option<String> {
    crate::diagnostics::sanitize_bounded(&plain_text(raw), MAX_RECORD_BYTES)
}

pub(super) fn plain_text(raw: &str) -> String {
    let mut result = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.next() {
                Some('[') => {
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    let mut escape = false;
                    for ch in chars.by_ref() {
                        if ch == '\u{7}' || (escape && ch == '\\') {
                            break;
                        }
                        escape = ch == '\u{1b}';
                    }
                }
                _ => {}
            }
        } else if !ch.is_control() || ch == '\n' || ch == '\t' {
            result.push(ch);
        }
    }
    result
}

#[cfg(test)]
mod tests;
