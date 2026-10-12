use std::path::Path;

use crate::error::{MigrateError, Result};

/// Production tree writes are disabled unless the user explicitly opts in
/// (settings + environment). Default: **no writes** to the live XAMPP root.
/// Reading files under the live XAMPP root (cold datadir copy, httpd -t). No writes.
pub fn production_reads_allowed(settings_flag: bool) -> bool {
    if settings_flag {
        return true;
    }
    match std::env::var("XAMPP_MIGRATE_ALLOW_PRODUCTION_READS") {
        Ok(v) => v == "1" || v.eq_ignore_ascii_case("true"),
        Err(_) => false,
    }
}

pub fn require_production_reads(settings_flag: bool, action: &str) -> Result<()> {
    if production_reads_allowed(settings_flag) {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(format!(
            "{action} is disabled. Enable allow_production_readonly_access in settings \
             or set XAMPP_MIGRATE_ALLOW_PRODUCTION_READS=1."
        )))
    }
}

pub fn production_writes_allowed(settings_flag: bool) -> bool {
    if !settings_flag {
        return false;
    }
    match std::env::var("XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES") {
        Ok(v) => v == "1" || v.eq_ignore_ascii_case("true"),
        Err(_) => false,
    }
}

pub fn require_production_writes(settings_flag: bool, action: &str) -> Result<()> {
    if production_writes_allowed(settings_flag) {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(format!(
            "{action} is disabled. Production XAMPP is never modified by default. \
             To enable (not recommended on a live machine), set allow_production_cutover in settings \
             AND set environment variable XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1."
        )))
    }
}

/// Returns true if `path` is under `production_root` (best-effort canonical compare).
pub fn path_is_under_production(production_root: &Path, path: &Path) -> bool {
    let prod = std::fs::canonicalize(production_root).ok();
    let target = std::fs::canonicalize(path).ok();
    match (prod, target) {
        (Some(p), Some(t)) => t.starts_with(p),
        _ => {
            let p = production_root.to_string_lossy().to_lowercase();
            let t = path.to_string_lossy().to_lowercase();
            t.starts_with(&p)
        }
    }
}

pub fn assert_target_not_production(
    production_root: &Path,
    target: &Path,
    settings_flag: bool,
) -> Result<()> {
    if path_is_under_production(production_root, target) {
        require_production_writes(settings_flag, "Writing under the production XAMPP root")?;
    }
    Ok(())
}
