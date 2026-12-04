//! Derived paths (rollback, config target) from the production install — never
//! assume a particular drive letter.

use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

/// Sibling rollback folder on the same volume as `production` (`{name}-original`).
pub fn default_rollback_root(production: &Path) -> PathBuf {
    suggest_rollback_root(production)
}

/// A non-existing rollback path for UI/CLI suggestions (empty configured rollback).
pub fn suggest_rollback_root(production_root: &Path) -> PathBuf {
    unique_sibling_original(production_root)
}

/// Refuses a non-empty rollback path that is not a full path: it would be placed
/// relative to the app's current folder, not next to XAMPP.
pub fn require_full_rollback_path(configured: &Path) -> Result<()> {
    if configured.as_os_str().is_empty() || configured.is_absolute() {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "rollback folder must be a full path, such as C:\\xampp-original; \"{}\" would be placed \
         relative to the app's current folder",
        configured.display()
    )))
}

/// Rollback path for cutover/autopilot — must not exist yet.
///
/// * `configured` empty → `{parent}/{stem}-original` (numeric suffix if taken).
/// * `configured` non-empty and missing → use as-is.
/// * `configured` non-empty and exists → error (no silent alternate path).
pub fn resolve_rollback_root(configured: &Path, production_root: &Path) -> Result<PathBuf> {
    require_full_rollback_path(configured)?;
    if configured.as_os_str().is_empty() {
        return Ok(unique_sibling_original(production_root));
    }
    if configured.exists() {
        return Err(MigrateError::GateBlocked(format!(
            "rollback folder already exists: {}; remove or rename it, or clear the rollback path \
             in settings to get a new suggestion",
            configured.display()
        )));
    }
    Ok(configured.to_path_buf())
}

fn unique_sibling_original(production: &Path) -> PathBuf {
    let parent = production
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(production);
    let stem = production
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("xampp");
    let mut candidate = parent.join(format!("{stem}-original"));
    let mut n = 2;
    while candidate.exists() {
        candidate = parent.join(format!("{stem}-original-{n}"));
        n += 1;
    }
    candidate
}

/// Production root as a config-package target (`C:/xampp` style).
pub fn default_config_target_root(production: &Path) -> String {
    production
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rollback_stays_on_production_drive() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let prod = std::env::temp_dir().join(format!("xampp-toolbox-pathdef-prod-{nanos}"));
        std::fs::create_dir_all(&prod).unwrap();
        let rb = default_rollback_root(&prod);
        assert!(
            !rb.to_string_lossy()
                .to_ascii_lowercase()
                .starts_with(r"d:\xampp-original"),
            "should not hard-code D:; got {}",
            rb.display()
        );
        assert!(rb.to_string_lossy().contains("original"));
        assert!(!rb.exists());
        let _ = std::fs::remove_dir_all(&prod);
    }

    #[test]
    fn configured_free_path_is_used() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let prod = std::env::temp_dir().join(format!("xampp-toolbox-pathdef-cfg-{nanos}"));
        std::fs::create_dir_all(&prod).unwrap();
        let free = prod
            .parent()
            .unwrap()
            .join(format!("rollback-free-{nanos}"));
        assert_eq!(resolve_rollback_root(&free, &prod).unwrap(), free);
        let _ = std::fs::remove_dir_all(&prod);
    }

    #[test]
    fn configured_existing_path_errors_instead_of_fallback() {
        let taken = std::env::temp_dir();
        let prod = std::env::temp_dir().join("xampp-toolbox-fake-prod-never-create");
        let err = resolve_rollback_root(&taken, &prod).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
    }

    #[test]
    fn relative_rollback_is_refused() {
        let prod = Path::new(r"C:\xampp");
        for bad in ["xampp-original", "C:xampp", r"\xampp"] {
            let err = resolve_rollback_root(Path::new(bad), prod).unwrap_err();
            assert!(
                err.to_string().contains("must be a full path"),
                "{bad}: {err}"
            );
        }
        assert!(require_full_rollback_path(Path::new(r"C:\xampp-original")).is_ok());
        assert!(require_full_rollback_path(Path::new("")).is_ok());
        assert!(resolve_rollback_root(Path::new(""), prod).is_ok());
    }
}
