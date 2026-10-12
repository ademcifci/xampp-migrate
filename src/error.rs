use thiserror::Error;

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
