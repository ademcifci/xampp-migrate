//! Derived paths (rollback, config target) from the production install — never
//! assume a particular drive letter.

use std::path::{Path, PathBuf};

/// Sibling rollback folder on the same volume as `production` (`{name}-original`).
pub fn default_rollback_root(production: &Path) -> PathBuf {
    resolve_rollback_root(Path::new(""), production)
}

/// Rollback path that must not exist yet.
///
/// * `configured` non-empty and missing on disk → use as-is.
/// * `configured` empty → `{parent}/{stem}-original` (with numeric suffix if taken).
/// * `configured` set but already exists → `{production}-before-upgrade-{date}` (same as autopilot).
pub fn resolve_rollback_root(configured: &Path, production_root: &Path) -> PathBuf {
    if !configured.as_os_str().is_empty() && !configured.exists() {
        return configured.to_path_buf();
    }
    if configured.as_os_str().is_empty() {
        return unique_sibling_original(production_root);
    }
    unique_before_upgrade(production_root)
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

fn unique_before_upgrade(production_root: &Path) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d");
    let base = format!("{}-before-upgrade-{stamp}", production_root.display());
    let mut candidate = PathBuf::from(&base);
    let mut n = 2;
    while candidate.exists() {
        candidate = PathBuf::from(format!("{base}-{n}"));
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
        let prod = std::env::temp_dir().join(format!("xampp-migrate-pathdef-prod-{nanos}"));
        std::fs::create_dir_all(&prod).unwrap();
        let rb = default_rollback_root(&prod);
        assert!(
            !rb.to_string_lossy().to_ascii_lowercase().starts_with(r"d:\xampp-original"),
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
        let prod = std::env::temp_dir().join(format!("xampp-migrate-pathdef-cfg-{nanos}"));
        std::fs::create_dir_all(&prod).unwrap();
        let free = prod.parent().unwrap().join(format!("rollback-free-{nanos}"));
        assert_eq!(resolve_rollback_root(&free, &prod), free);
        let _ = std::fs::remove_dir_all(&prod);
    }
}
