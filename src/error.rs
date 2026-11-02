use thiserror::Error;

/// Error-handling convention across this crate (noted as a low-priority
/// consistency item in docs/AUDIT.md — documented rather than refactored,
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

impl From<serde_json::Error> for MigrateError {
    fn from(value: serde_json::Error) -> Self {
        MigrateError::Other(value.to_string())
    }
}

pub type Result<T> = std::result::Result<T, MigrateError>;
