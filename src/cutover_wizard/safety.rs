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
    pub fn by_confirmation(
        typed_production_path: &str,
        session: &CutoverWizardSession,
    ) -> Result<Self> {
        Self::check_confirmation(
            typed_production_path,
            &session.production_root,
            session.rollback_root.clone(),
            Some(session.created_at),
            crate::elevation::process_is_elevated(),
        )
    }

    /// Same confirmation rules as the wizard, without an active session (component
    /// updates, local domains, autopilot when no session file exists yet).
    pub fn by_confirmation_for_install(
        typed_production_path: &str,
        production_root: &Path,
        rollback_root: &Path,
    ) -> Result<Self> {
        Self::check_confirmation(
            typed_production_path,
            production_root,
            rollback_root.to_path_buf(),
            None,
            crate::elevation::process_is_elevated(),
        )
    }

    fn check_confirmation(
        typed_production_path: &str,
        production_root: &Path,
        rollback_root: PathBuf,
        session_created_at: Option<DateTime<Utc>>,
        elevated: bool,
    ) -> Result<Self> {
        if !elevated {
            return Err(MigrateError::GateBlocked(
                "authorizing production changes needs administrator rights; restart as administrator first"
                    .into(),
            ));
        }
        let typed = normalize_typed_path(typed_production_path);
        if typed.is_empty() || typed != normalize_typed_path(&production_root.to_string_lossy()) {
            return Err(MigrateError::GateBlocked(format!(
                "typed path does not match the production XAMPP folder ({})",
                production_root.display()
            )));
        }
        Ok(Self {
            production_root: production_root.to_path_buf(),
            rollback_root,
            session_created_at: session_created_at.unwrap_or(DateTime::<Utc>::MIN_UTC),
            granted_at: Utc::now(),
        })
    }

    #[cfg(test)]
    pub(crate) fn check_confirmation_for_test(
        typed_production_path: &str,
        session: &CutoverWizardSession,
        elevated: bool,
    ) -> Result<Self> {
        Self::check_confirmation(
            typed_production_path,
            &session.production_root,
            session.rollback_root.clone(),
            Some(session.created_at),
            elevated,
        )
    }

    #[cfg(test)]
    pub(crate) fn granted_for_test(session: &CutoverWizardSession) -> Self {
        Self::check_confirmation(
            &session.production_root.to_string_lossy(),
            &session.production_root,
            session.rollback_root.clone(),
            Some(session.created_at),
            true,
        )
        .unwrap()
    }

    /// A grant for `production_root` with no session, as the typed-folder
    /// confirmation gives an elevated app before a session exists.
    #[cfg(test)]
    pub(crate) fn granted_for_install_for_test(production_root: &Path) -> Self {
        Self::check_confirmation(
            &production_root.to_string_lossy(),
            production_root,
            production_root.with_extension("old"),
            None,
            true,
        )
        .unwrap()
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

    /// Whether this in-memory grant applies to the given install folder (normalized
    /// path compare). Used when there is no wizard session or the session was reset.
    pub fn covers_install_root(&self, install_root: &Path) -> bool {
        normalize_typed_path(&self.production_root.to_string_lossy())
            == normalize_typed_path(&install_root.to_string_lossy())
    }
}

pub(crate) fn normalize_typed_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    let path = PathBuf::from(trimmed);
    if let Ok(normalized) = crate::safety_io::normalized(&path) {
        return normalized
            .to_string_lossy()
            .trim_end_matches('\\')
            .to_ascii_lowercase();
    }
    trimmed
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// How to allow **writes** to the live XAMPP tree (shared by CLI/GUI gate errors).
pub const PRODUCTION_WRITES_ACCESS_HELP: &str = "Production XAMPP is never modified by default. \
Allow writes using one path: (1) Restart as administrator, then type the exact XAMPP folder when \
the app asks (cutover wizard Authorize, or at each PHP/MariaDB/phpMyAdmin/Local HTTPS/Local domains \
switch) — no environment variables needed; or (2) for cutover wizard live steps only, enable \
allow_production_cutover in Advanced settings and set XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 before \
starting the app — both the checkbox and the env var are required.";

/// How to allow **read-only** touches (cold datadir copy, httpd -t, etc.).
pub const PRODUCTION_READS_ACCESS_HELP: &str = "Allow read-only production access using one path: \
(1) restart as administrator and authorize by typing the exact XAMPP folder (cutover wizard Authorize \
covers the session); or (2) enable allow_production_readonly_access in Advanced settings; or (3) set \
XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS=1 before starting the app (settings checkbox or env alone is enough).";

/// Error for a production-writing action that isn't allowed, whichever
/// opt-in path was expected.
pub fn writes_blocked_error(action: &str) -> MigrateError {
    MigrateError::GateBlocked(format!(
        "{action} is disabled. {PRODUCTION_WRITES_ACCESS_HELP}"
    ))
}

pub fn reads_blocked_error(action: &str) -> MigrateError {
    MigrateError::GateBlocked(format!(
        "{action} is disabled. {PRODUCTION_READS_ACCESS_HELP}"
    ))
}

/// Production tree writes are disabled unless the user explicitly opts in
/// (settings + environment). Default: **no writes** to the live XAMPP root.
/// Reading files under the live XAMPP root (cold datadir copy, httpd -t). No writes.
pub fn production_reads_allowed(settings_flag: bool) -> bool {
    if settings_flag {
        return true;
    }
    match std::env::var("XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS") {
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
    match std::env::var("XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES") {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductionPathRelation {
    Under,
    Outside,
    Unknown,
}

pub fn production_path_relation(production_root: &Path, path: &Path) -> ProductionPathRelation {
    let prod = crate::safety_io::normalized(production_root).ok();
    let target = crate::safety_io::normalized(path).ok();
    match (prod, target) {
        (Some(p), Some(t)) if t.starts_with(&p) => ProductionPathRelation::Under,
        (Some(_), Some(_)) => ProductionPathRelation::Outside,
        _ => ProductionPathRelation::Unknown,
    }
}

/// Lowercased path string with trailing separators trimmed, for the
/// best-effort fallback comparison below (used only when canonicalize
/// fails, e.g. the target doesn't exist yet).
/// Returns true when `path` is definitely under `production_root`. Unresolvable
/// paths return false — use `production_path_relation` when fail-closed is needed.
pub fn path_is_under_production(production_root: &Path, path: &Path) -> bool {
    matches!(
        production_path_relation(production_root, path),
        ProductionPathRelation::Under
    )
}

pub fn assert_target_not_production(
    production_root: &Path,
    target: &Path,
    settings_flag: bool,
) -> Result<()> {
    match production_path_relation(production_root, target) {
        ProductionPathRelation::Under => {
            require_production_writes(settings_flag, "Writing under the production XAMPP root")?;
        }
        ProductionPathRelation::Outside => {}
        ProductionPathRelation::Unknown => {
            return Err(MigrateError::GateBlocked(
                "could not resolve the target path against the production root; fix the path \
                 or enable production writes if this location is definitely under production"
                    .into(),
            ));
        }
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
            revision: 0,
            work_root: PathBuf::from(r"W:\work"),
            production_root: PathBuf::from(production),
            staged_version: "9.9.9".into(),
            rollback_root: PathBuf::from(rollback),
            current_step: crate::cutover_wizard::session::WizardStepId::Initialize,
            history: Vec::new(),
            production_writes_enabled: false,
            promote_live_completed: false,
            preserve_promote_acls: false,
            health_baseline_weak: false,
            health_baseline_db_ok: false,
            weak_baseline_acknowledged: false,
            accepted_at: None,
            confirmed_service_registrations: Vec::new(),
            staged_corrupt_db_actions: None,
            confirmed_corrupt_exclusions: Vec::new(),
        }
    }

    #[test]
    fn authorization_requires_elevation() {
        let s = session(r"D:\xampp", r"D:\xampp-original");
        let err = ProductionAuthorization::check_confirmation_for_test(r"D:\xampp", &s, false)
            .unwrap_err();
        assert!(err.to_string().contains("administrator"), "{err}");
    }

    #[test]
    fn authorization_requires_the_exact_production_path() {
        let s = session(r"D:\xampp", r"D:\xampp-original");
        for wrong in [
            "",
            "   ",
            r"D:\xampp2",
            r"C:\xampp",
            r"D:\xampp\htdocs",
            "yes",
        ] {
            assert!(
                ProductionAuthorization::check_confirmation_for_test(wrong, &s, true).is_err(),
                "{wrong:?} must not authorize"
            );
        }
    }

    #[test]
    fn authorization_accepts_harmless_spelling_differences() {
        let s = session(r"D:\xampp", r"D:\xampp-original");
        for typed in [r"D:\xampp", "d:/xampp", r"D:\XAMPP\", "  \"D:\\xampp\"  "] {
            assert!(
                ProductionAuthorization::check_confirmation_for_test(typed, &s, true).is_ok(),
                "{typed:?} should authorize"
            );
        }
    }

    #[test]
    fn authorization_still_covers_install_after_session_reset() {
        let s = session(r"D:\xampp", r"D:\xampp-original");
        let auth =
            ProductionAuthorization::check_confirmation_for_test(r"D:\xampp", &s, true).unwrap();
        let mut reset = s.clone();
        reset.created_at = s.created_at + chrono::Duration::seconds(1);
        assert!(!auth.covers(&reset));
        assert!(auth.covers_install_root(&s.production_root));
    }

    #[test]
    fn authorization_only_covers_the_session_it_was_granted_for() {
        let s = session(r"D:\xampp", r"D:\xampp-original");
        let auth =
            ProductionAuthorization::check_confirmation_for_test(r"D:\xampp", &s, true).unwrap();
        assert!(auth.covers(&s));

        let mut reset = s.clone();
        reset.created_at = s.created_at + chrono::Duration::seconds(1);
        assert!(
            !auth.covers(&reset),
            "a reset session needs a fresh authorization"
        );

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

    #[test]
    fn unresolvable_path_is_unknown_not_outside() {
        assert_eq!(
            production_path_relation(Path::new(""), Path::new("")),
            ProductionPathRelation::Unknown
        );
    }
}
