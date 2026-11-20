use thiserror::Error;

/// Error-handling convention across this crate (noted as a low-priority
/// consistency item in docs/archive/AUDIT.md — documented rather than refactored,
/// since unifying three call sites' error types isn't worth the churn for
/// a tool with one real consumer, the CLI/GUI in this same workspace):
///
/// - Most of the library (`cutover_wizard`, `stage`, `services`, `release`,
///   `wordpress_rollout`, ...) returns `Result<T>` (this module's alias)
///   using `MigrateError`, since callers routinely need to distinguish a
///   gate-blocked/dry-run outcome from a hard I/O failure.
/// - `audit`/`backup` return `std::io::Result<T>` directly — their only
///   failure modes really are I/O, and `discover()`'s `MigrateError` gets
///   converted via `std::io::Error::new` at the one call site that needs
///   it, rather than threading a second error type through for no benefit.
/// - `main.rs` (the CLI binary) uses `anyhow::Result` throughout, since a
///   binary's `main` just needs to print and exit, not pattern-match on
///   error variants — `MigrateError`/`io::Error` both convert into it via
///   `anyhow`'s blanket `std::error::Error` impl.
#[derive(Debug, Error)]
pub enum MigrateError {
    #[error("XAMPP installation not found at {0}")]
    InstallNotFound(String),
    #[error("required tool not found: {0}")]
    ToolMissing(String),
    #[error("backup manifest invalid: {0}")]
    InvalidManifest(String),
    #[error("phase gate blocked: {0}")]
    GateBlocked(String),
    /// The post-cutover health check found something worse than before.
    /// `http_only`: MariaDB is as it was; only site checks failed.
    #[error("phase gate blocked: {message}")]
    HealthCheckFailed { http_only: bool, message: String },
    #[error("cancelled by user")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

impl From<std::io::Error> for MigrateError {
    fn from(value: std::io::Error) -> Self {
        MigrateError::Other(value.to_string())
    }
}

impl MigrateError {
    /// An I/O failure that names the file it happened on.
    pub fn io_at(path: &std::path::Path, err: &std::io::Error) -> Self {
        MigrateError::Other(format!("{}: {err}", path.display()))
    }
}

/// How a text config file was stored, so a rewrite can put the bytes back
/// the same way. Windows-1252 is the fallback for ANSI files (Notepad);
/// every byte maps to one char and back, so unrelated bytes survive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Windows1252,
}

const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{8D}', '\u{017D}', '\u{8F}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{9D}', '\u{017E}', '\u{0178}',
];

impl TextEncoding {
    pub fn decode(bytes: &[u8]) -> (String, TextEncoding) {
        match std::str::from_utf8(bytes) {
            Ok(s) => (s.to_string(), TextEncoding::Utf8),
            Err(_) => (
                bytes
                    .iter()
                    .map(|&b| match b {
                        0x80..=0x9F => CP1252_HIGH[(b - 0x80) as usize],
                        _ => b as char,
                    })
                    .collect(),
                TextEncoding::Windows1252,
            ),
        }
    }

    pub fn encode(self, text: &str) -> Result<Vec<u8>> {
        match self {
            TextEncoding::Utf8 => Ok(text.as_bytes().to_vec()),
            TextEncoding::Windows1252 => text
                .chars()
                .map(|c| match c as u32 {
                    0..=0x7F | 0xA0..=0xFF => Ok(c as u32 as u8),
                    _ => CP1252_HIGH
                        .iter()
                        .position(|&h| h == c)
                        .map(|i| 0x80 + i as u8)
                        .ok_or_else(|| {
                            MigrateError::Other(format!(
                                "character '{c}' can't be stored in this ANSI (Windows-1252) file"
                            ))
                        }),
                })
                .collect(),
        }
    }
}

/// Reads a text config file as UTF-8, or Windows-1252 when it isn't valid
/// UTF-8. Errors name the file.
pub fn read_text_file(path: &std::path::Path) -> Result<(String, TextEncoding)> {
    let bytes = std::fs::read(path).map_err(|e| MigrateError::io_at(path, &e))?;
    Ok(TextEncoding::decode(&bytes))
}

impl From<serde_json::Error> for MigrateError {
    fn from(value: serde_json::Error) -> Self {
        MigrateError::Other(value.to_string())
    }
}

pub type Result<T> = std::result::Result<T, MigrateError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_1252_round_trips_every_byte() {
        let all: Vec<u8> = (0..=255u8).collect();
        let (text, enc) = TextEncoding::decode(&all);
        assert_eq!(enc, TextEncoding::Windows1252);
        assert_eq!(enc.encode(&text).unwrap(), all);
        let (utf8, enc) = TextEncoding::decode("caf\u{e9}".as_bytes());
        assert_eq!((utf8.as_str(), enc), ("caf\u{e9}", TextEncoding::Utf8));
        assert!(TextEncoding::Windows1252.encode("\u{416}").is_err());
    }

    #[test]
    fn read_errors_name_the_file() {
        let p = std::env::temp_dir().join("xt-missing-config-file.ini");
        let err = read_text_file(&p).unwrap_err().to_string();
        assert!(err.contains("xt-missing-config-file.ini"), "{err}");
    }
}
