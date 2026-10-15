use chrono::{DateTime, Utc};
use serde::Serialize;
use std::path::{Path, PathBuf};

use crate::cutover_wizard::session::CutoverWizardSession;
use crate::error::{MigrateError, Result};

/// In-app alternative to the settings flag + env var opt-in: the operator
/// types the production path while the app runs elevated. Bound to one
/// wizard session (its paths and creation time), so it can't authorize a
/// different target or a reset session.
///
/// Deliberately Serialize-only with private fields: the only way to get one
/// is `by_confirmation`, never by loading it from disk or IPC.
#[derive(Debug, Clone, Serialize)]
pub struct ProductionAuthorization {
    production_root: PathBuf,
    rollback_root: PathBuf,
    session_created_at: DateTime<Utc>,
    granted_at: DateTime<Utc>,
}

impl ProductionAuthorization {
    pub fn by_confirmation(typed_production_path: &str, session: &CutoverWizardSession) -> Result<Self> {
        Self::check_confirmation(
            typed_production_path,
            session,
            crate::elevation::process_is_elevated(),
        )
    }

    fn check_confirmation(
        typed_production_path: &str,
        session: &CutoverWizardSession,
        elevated: bool,
    ) -> Result<Self> {
        if !elevated {
            return Err(MigrateError::GateBlocked(
                "authorizing production changes needs administrator rights; restart as administrator first"
                    .into(),
            ));
        }
        let typed = normalize_typed_path(typed_production_path);
        if typed.is_empty() || typed != normalize_typed_path(&session.production_root.to_string_lossy()) {
            return Err(MigrateError::GateBlocked(format!(
                "typed path does not match this session's production root ({})",
                session.production_root.display()
            )));
        }
        Ok(Self {
            production_root: session.production_root.clone(),
            rollback_root: session.rollback_root.clone(),
            session_created_at: session.created_at,
            granted_at: Utc::now(),
        })
    }

    #[cfg(test)]
    pub(crate) fn granted_for_test(session: &CutoverWizardSession) -> Self {
        Self::check_confirmation(&session.production_root.to_string_lossy(), session, true).unwrap()
    }

    pub fn covers(&self, session: &CutoverWizardSession) -> bool {
        self.session_created_at == session.created_at
            && self.production_root == session.production_root
            && self.rollback_root == session.rollback_root
    }

    pub fn production_root(&self) -> &Path {
        &self.production_root
    }

    pub fn granted_at(&self) -> DateTime<Utc> {
        self.granted_at
    }
}

fn normalize_typed_path(raw: &str) -> String {
    raw.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// Error for a production-writing action that isn't allowed, whichever
/// opt-in path was expected.
pub fn writes_blocked_error(action: &str) -> MigrateError {
    MigrateError::GateBlocked(format!(
        "{action} is disabled. Production XAMPP is never modified by default. \
         To enable (not recommended on a live machine), either set allow_production_cutover \
         in settings AND environment variable XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1, \
         or authorize production changes in the app (administrator + typed production path)."
    ))
}

pub fn reads_blocked_error(action: &str) -> MigrateError {
    MigrateError::GateBlocked(format!(
        "{action} is disabled. Enable allow_production_readonly_access in settings, \
         set XAMPP_MIGRATE_ALLOW_PRODUCTION_READS=1, or authorize production changes in the app."
    ))
}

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
        Err(reads_blocked_error(action))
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
        Err(writes_blocked_error(action))
    }
}

/// Lowercased path string with trailing separators trimmed, for the
/// best-effort fallback comparison below (used only when canonicalize
/// fails, e.g. the target doesn't exist yet).
fn normalize_for_compare(p: &Path) -> String {
    p.to_string_lossy()
        .to_lowercase()
        .trim_end_matches(['\\', '/'])
        .to_string()
}

/// Returns true if `path` is under `production_root` (best-effort canonical compare).
pub fn path_is_under_production(production_root: &Path, path: &Path) -> bool {
    let prod = std::fs::canonicalize(production_root).ok();
    let target = std::fs::canonicalize(path).ok();
    match (prod, target) {
        (Some(p), Some(t)) => t.starts_with(p),
        _ => {
            let p = normalize_for_compare(production_root);
            let t = normalize_for_compare(path);
            // Require a full path-segment match so a trailing separator on
            // either side doesn't cause a false negative, and a sibling
            // directory that merely shares the prefix (e.g. "D:\xampp2"
            // against "D:\xampp") doesn't cause a false positive.
            t == p || t.starts_with(&format!("{p}\\")) || t.starts_with(&format!("{p}/"))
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

#[cfg(test)]
mod tests {
    use super::*;

    // These exercise the fallback (non-canonicalized) branch by using
    // paths that don't exist on disk, so `std::fs::canonicalize` fails
    // for both sides and the string-based comparison is what's tested.

    #[test]
    fn trailing_slash_on_production_root_still_matches_exact_target() {
        let prod = Path::new(r"D:\xampp-does-not-exist\");
        let target = Path::new(r"D:\xampp-does-not-exist");
        assert!(path_is_under_production(prod, target));
    }

    #[test]
    fn sibling_directory_with_shared_prefix_is_not_production() {
        let prod = Path::new(r"D:\xampp-does-not-exist");
        let target = Path::new(r"D:\xampp-does-not-exist-2\htdocs");
        assert!(!path_is_under_production(prod, target));
    }

    fn session(production: &str, rollback: &str) -> CutoverWizardSession {
        CutoverWizardSession {
            created_at: Utc::now(),
            updated_at: Utc::now(),
            work_root: PathBuf::from(r"W:\work"),
            production_root: PathBuf::from(production),
            staged_version: "9.9.9".into(),
            rollback_root: PathBuf::from(rollback),
            current_step: crate::cutover_wizard::session::WizardStepId::Initialize,
            history: Vec::new(),
            production_writes_enabled: false,
            promote_live_completed: false,
            preserve_promote_acls: false,
        }
    }

    #[test]
    fn authorization_requires_elevation() {
        let s = session(r"D:\xampp", r"D:\xampp-original");
        let err = ProductionAuthorization::check_confirmation(r"D:\xampp", &s, false).unwrap_err();
        assert!(err.to_string().contains("administrator"), "{err}");
    }

    #[test]
    fn authorization_requires_the_exact_production_path() {
        let s = session(r"D:\xampp", r"D:\xampp-original");
        for wrong in ["", "   ", r"D:\xampp2", r"C:\xampp", r"D:\xampp\htdocs", "yes"] {
            assert!(
                ProductionAuthorization::check_confirmation(wrong, &s, true).is_err(),
                "{wrong:?} must not authorize"
            );
        }
    }

    #[test]
    fn authorization_accepts_harmless_spelling_differences() {
        let s = session(r"D:\xampp", r"D:\xampp-original");
        for typed in [r"D:\xampp", "d:/xampp", r"D:\XAMPP\", "  \"D:\\xampp\"  "] {
            assert!(
                ProductionAuthorization::check_confirmation(typed, &s, true).is_ok(),
                "{typed:?} should authorize"
            );
        }
    }

    #[test]
    fn authorization_only_covers_the_session_it_was_granted_for() {
        let s = session(r"D:\xampp", r"D:\xampp-original");
        let auth = ProductionAuthorization::check_confirmation(r"D:\xampp", &s, true).unwrap();
        assert!(auth.covers(&s));

        let mut reset = s.clone();
        reset.created_at = s.created_at + chrono::Duration::seconds(1);
        assert!(!auth.covers(&reset), "a reset session needs a fresh authorization");

        let mut other_target = s.clone();
        other_target.production_root = PathBuf::from(r"E:\xampp");
        assert!(!auth.covers(&other_target));

        let mut other_rollback = s.clone();
        other_rollback.rollback_root = PathBuf::from(r"D:\elsewhere");
        assert!(!auth.covers(&other_rollback));
    }

    #[test]
    fn real_subdirectory_is_under_production() {
        let prod = Path::new(r"D:\xampp-does-not-exist");
        let target = Path::new(r"D:\xampp-does-not-exist\htdocs\site");
        assert!(path_is_under_production(prod, target));
    }
}
