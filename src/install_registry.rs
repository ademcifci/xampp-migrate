//! Which work folders have changed an install. Recovery state (component
//! journals, an unfinished full upgrade, local domains and HTTPS) lives in
//! the work folder that made the change, so another work folder for the same
//! install wouldn't see it. Each work folder that changes an install leaves
//! an entry under `%ProgramData%\XAMPP Toolbox\installs\<install>\`, and a
//! change refuses while another registered work folder still has state for
//! that install. Entries are never removed: one for a work folder that has
//! nothing open (or no longer exists) doesn't block anything.
//!
//! Each work folder writes only its own entry file, so an administrator and
//! a standard user (test instances) never need to rewrite each other's file.
//! Call while holding the install's operation lock.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

use crate::component_swap::{Component, OpenUpgrade};
use crate::error::{MigrateError, Result};

/// What the change would conflict with in another work folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Component switches, repairs and the full upgrade: another folder's
    /// unfinished updates.
    Upgrade,
    /// Adding local domains or HTTPS: also another folder's local domains
    /// and HTTPS, which this change would rewrite without.
    LocalConfig,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    xampp_root: PathBuf,
    work_root: PathBuf,
    registered_at: chrono::DateTime<chrono::Utc>,
}

/// The machine-wide registry under %ProgramData%. A per-user fallback
/// (%TEMP%) would give each account its own registry and hide another
/// account's open work, so a missing %ProgramData% refuses. The override is
/// for test builds only: a release build ignores it.
fn base_dir() -> Result<PathBuf> {
    if cfg!(any(test, debug_assertions)) {
        if let Some(dir) = std::env::var_os("XAMPP_TOOLBOX_INSTALL_REGISTRY") {
            return Ok(PathBuf::from(dir));
        }
    }
    if cfg!(test) {
        return Ok(std::env::temp_dir().join("xampp-toolbox-test-install-registry"));
    }
    machine_base(std::env::var_os("ProgramData"))
}

fn machine_base(program_data: Option<std::ffi::OsString>) -> Result<PathBuf> {
    let program_data = program_data.filter(|p| !p.is_empty()).ok_or_else(|| {
        MigrateError::GateBlocked(
            "%ProgramData% isn't set, so the machine-wide record of which work folders changed this install can't \
             be found; nothing was changed"
                .into(),
        )
    })?;
    Ok(PathBuf::from(program_data)
        .join("XAMPP Toolbox")
        .join("installs"))
}

fn key(normalized: &Path) -> String {
    hex::encode(Sha256::digest(normalized.to_string_lossy().as_bytes()))[..32].to_string()
}

/// The drive or share `path` is on (`C:\`, `\\?\UNC\server\share\`).
fn volume_root(path: &Path) -> PathBuf {
    use std::path::Component;
    path.components()
        .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        .collect()
}

fn same(a: &Path, b: &Path) -> bool {
    crate::safety_io::normalized(a).ok().as_deref() == Some(b)
}

/// Refuses while another registered work folder has state for `install`
/// (see `Scope`), then records `work` as one that has changed it.
pub fn claim(install: &Path, work: &Path, scope: Scope) -> Result<()> {
    claim_in(&base_dir()?, install, work, scope)
}

/// [`claim`]'s refusal without recording anything: for checks that must
/// come before any change (settings included).
pub fn ensure_no_other_open_work(install: &Path, work: &Path, scope: Scope) -> Result<()> {
    check_in(&base_dir()?, install, work, scope)
}

/// Refuse launching a server turned off from another registered work folder.
/// Call under the install lock. Stopping remains safe and does not use this.
pub fn ensure_no_other_off_server(install: &Path, work: &Path, id: &str) -> Result<()> {
    check_in_with_server(&base_dir()?, install, work, Scope::Upgrade, Some(id))
}

fn claim_in(base: &Path, install: &Path, work: &Path, scope: Scope) -> Result<()> {
    check_in(base, install, work, scope)?;
    record_in(base, install, work)
}

fn check_in(base: &Path, install: &Path, work: &Path, scope: Scope) -> Result<()> {
    check_in_with_server(base, install, work, scope, None)
}

fn check_in_with_server(
    base: &Path,
    install: &Path,
    work: &Path,
    scope: Scope,
    server: Option<&str>,
) -> Result<()> {
    let install_id = crate::safety_io::normalized(install)?;
    let work_id = crate::safety_io::normalized(work)?;
    let dir = base.join(key(&install_id));
    let mut conflicts = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries.collect::<std::io::Result<Vec<_>>>()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Some(other) = std::fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Entry>(&raw).ok())
        else {
            conflicts.push(format!(
                "the install registry entry {} is unreadable; delete it once you've checked no other \
                 work folder has an unfinished update for this install",
                path.display()
            ));
            continue;
        };
        if same(&other.work_root, &work_id) {
            continue;
        }
        // Gone only when Windows says it doesn't exist: access denied (another
        // account's folder) can hide an open journal, so it counts as unknown.
        let exists = match std::fs::metadata(&other.work_root) {
            Ok(meta) => meta.is_dir(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                conflicts.push(format!(
                    "{} can't be checked ({e}), so it may hold an unfinished update; open it as the account that \
                     owns it, or delete {} if that work folder is gone for good",
                    other.work_root.display(),
                    path.display()
                ));
                continue;
            }
        };
        if !exists {
            // Deleted from a drive that's still here: nothing open there. An
            // unplugged drive or offline share may still hold an open journal.
            if !volume_root(&other.work_root).is_dir() {
                conflicts.push(format!(
                    "{} can't be reached (its drive or network share isn't connected), so its recovery state \
                     can't be checked; reconnect it, or delete {} if that work folder is gone for good",
                    other.work_root.display(),
                    path.display()
                ));
            }
            continue;
        }
        let mut reasons = open_state(&other.work_root, &install_id, scope);
        if let Some(id) = server {
            match crate::modules::power_state(&install_id, &other.work_root, id) {
                Ok(Some(
                    crate::component_power::PowerState::Off
                    | crate::component_power::PowerState::TurningOff
                    | crate::component_power::PowerState::TurningOn,
                )) => reasons.push(format!("{id} turned off or being changed")),
                Err(e) => reasons.push(format!("an unreadable {id} power record ({e})")),
                _ => {}
            }
        }
        if !reasons.is_empty() {
            conflicts.push(format!(
                "{} has {}",
                other.work_root.display(),
                reasons.join(", ")
            ));
        }
    }
    if !conflicts.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "{} was also changed from another work folder: {}. Finish or undo that in its own work \
             folder (point the app's work folder at it) before changing this install from {}",
            install.display(),
            conflicts.join("; "),
            work.display()
        )));
    }
    Ok(())
}

fn record_in(base: &Path, install: &Path, work: &Path) -> Result<()> {
    let install_id = crate::safety_io::normalized(install)?;
    let work_id = crate::safety_io::normalized(work)?;
    let dir = base.join(key(&install_id));
    let own = dir.join(format!("{}.json", key(&work_id)));
    if !own.is_file() {
        let entry = Entry {
            xampp_root: install_id,
            work_root: work_id,
            registered_at: chrono::Utc::now(),
        };
        crate::safety_io::atomic_write(&own, &serde_json::to_vec_pretty(&entry)?).map_err(|e| {
            MigrateError::GateBlocked(format!(
                "couldn't record this work folder in the install registry ({}): {e}",
                own.display()
            ))
        })?;
    }
    Ok(())
}

/// What `work` holds for `install` that a change from elsewhere would
/// conflict with. Unreadable state counts, so it's never silently ignored.
fn open_state(work: &Path, install: &Path, scope: Scope) -> Vec<String> {
    let mut reasons = Vec::new();
    if crate::local_config::pending(work) {
        reasons.push("an interrupted local configuration change".into());
    }
    for component in Component::all() {
        for file in component.journal_files() {
            let path = work.join(file);
            let raw = match std::fs::read(&path) {
                Ok(raw) => raw,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    reasons.push(format!(
                        "unreadable recovery state ({}: {e})",
                        path.display()
                    ));
                    continue;
                }
            };
            let value: Option<serde_json::Value> = serde_json::from_slice(&raw).ok();
            let step = value
                .as_ref()
                .and_then(|v| v.get("step"))
                .and_then(|s| s.as_str());
            let root = value
                .as_ref()
                .and_then(|v| v.get("xampp_root"))
                .and_then(|r| r.as_str())
                .map(PathBuf::from);
            let open = step.is_none_or(|s| !component.is_closed_journal(file, s));
            if open && root.as_deref().is_none_or(|r| same(r, install)) {
                reasons.push(format!("an unfinished update ({})", file));
            }
        }
    }
    match crate::component_swap::open_full_upgrade(work) {
        Ok(Some(OpenUpgrade::Automatic(root) | OpenUpgrade::Wizard(root)))
            if same(&root, install) =>
        {
            reasons.push("an unfinished full upgrade".into());
        }
        Ok(_) => {}
        Err(_) => reasons.push("an unreadable full-upgrade run file".into()),
    }
    if scope == Scope::LocalConfig {
        match crate::local_sites::checked_state(work) {
            Ok(Some(s)) if !s.sites.is_empty() && same(&s.xampp_root, install) => {
                reasons.push("local domains".into())
            }
            Err(e) => reasons.push(format!("unreadable local domains state: {e}")),
            _ => {}
        }
        match crate::local_https::checked_state(work) {
            Ok(Some(s)) if same(&s.xampp_root, install) => reasons.push("Local HTTPS".into()),
            Err(e) => reasons.push(format!("unreadable Local HTTPS state: {e}")),
            _ => {}
        }
    }
    reasons
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_is_machine_wide_or_nothing() {
        assert!(machine_base(None)
            .unwrap_err()
            .to_string()
            .contains("ProgramData"));
        assert!(machine_base(Some("".into())).is_err());
        assert!(machine_base(Some("C:/ProgramData".into()))
            .unwrap()
            .ends_with("XAMPP Toolbox/installs"));
    }

    struct Fixture {
        base: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let base = std::env::temp_dir().join(format!(
                "xampp-install-registry-{:016x}",
                rand::random::<u64>()
            ));
            for dir in ["registry", "xampp", "work-a", "work-b"] {
                std::fs::create_dir_all(base.join(dir)).unwrap();
            }
            Self { base }
        }
        fn path(&self, name: &str) -> PathBuf {
            self.base.join(name)
        }
        fn claim(&self, work: &str, scope: Scope) -> Result<()> {
            claim_in(
                &self.path("registry"),
                &self.path("xampp"),
                &self.path(work),
                scope,
            )
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn journal(work: &Path, component: Component, step: &str, root: &Path) {
        let body = serde_json::json!({ "step": step, "xampp_root": root });
        std::fs::write(
            work.join(component.journal_file()),
            serde_json::to_vec(&body).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn php_settings_in_another_work_folder_block_until_verified() {
        let f = Fixture::new();
        f.claim("work-a", Scope::Upgrade).unwrap();
        let file = f
            .path("work-a")
            .join(crate::php_update::settings_apply::JOURNAL_FILE);
        std::fs::write(
            &file,
            serde_json::to_vec(&serde_json::json!({
                "step": "written", "xampp_root": f.path("xampp")
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(f
            .claim("work-b", Scope::Upgrade)
            .unwrap_err()
            .to_string()
            .contains("php-settings-journal.json"));
        std::fs::write(
            &file,
            serde_json::to_vec(&serde_json::json!({
                "step": "verified", "xampp_root": f.path("xampp")
            }))
            .unwrap(),
        )
        .unwrap();
        f.claim("work-b", Scope::Upgrade).unwrap();
    }

    #[test]
    fn another_work_folder_cannot_start_a_server_turned_off_here() {
        let f = Fixture::new();
        f.claim("work-a", Scope::Upgrade).unwrap();
        let path = crate::component_power::journal_path(&f.path("work-a"), "tomcat");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let record = crate::component_power::PowerJournal {
            id: "tomcat".into(),
            xampp_root: f.path("xampp"),
            services: vec![],
            autostart_previous: None,
            state: crate::component_power::PowerState::Off,
            time: String::new(),
        };
        std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        let check = |server| {
            check_in_with_server(
                &f.path("registry"),
                &f.path("xampp"),
                &f.path("work-b"),
                Scope::Upgrade,
                server,
            )
        };
        let error = check(Some("tomcat")).unwrap_err().to_string();
        assert!(
            error.contains("work-a") && error.contains("tomcat"),
            "{error}"
        );
        assert!(check(None).is_ok());
        assert!(check(Some("mailpit")).is_ok());
        let mut other = record;
        other.xampp_root = f.path("another-install");
        std::fs::write(path, serde_json::to_vec(&other).unwrap()).unwrap();
        assert!(check(Some("tomcat")).is_ok());
    }

    #[test]
    fn an_open_journal_in_another_work_folder_blocks_until_it_is_closed() {
        let f = Fixture::new();
        f.claim("work-a", Scope::Upgrade).unwrap();
        journal(
            &f.path("work-a"),
            Component::Php,
            "switched",
            &f.path("xampp"),
        );
        let err = f.claim("work-b", Scope::Upgrade).unwrap_err().to_string();
        assert!(
            err.contains("php-update-journal.json") && err.contains("work-a"),
            "{err}"
        );
        // Its own work folder isn't blocked by itself.
        f.claim("work-a", Scope::Upgrade).unwrap();
        journal(
            &f.path("work-a"),
            Component::Php,
            "rolled_back",
            &f.path("xampp"),
        );
        f.claim("work-b", Scope::Upgrade).unwrap();
    }

    #[test]
    fn checking_before_preparation_refuses_like_a_claim_but_records_nothing() {
        let f = Fixture::new();
        f.claim("work-a", Scope::Upgrade).unwrap();
        journal(
            &f.path("work-a"),
            Component::Php,
            "switched",
            &f.path("xampp"),
        );
        let registry = f.path("registry");
        let entries = || {
            walkdir::WalkDir::new(&registry)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
                .count()
        };
        let before = entries();
        assert!(check_in(
            &registry,
            &f.path("xampp"),
            &f.path("work-b"),
            Scope::Upgrade
        )
        .is_err());
        journal(
            &f.path("work-a"),
            Component::Php,
            "rolled_back",
            &f.path("xampp"),
        );
        check_in(
            &registry,
            &f.path("xampp"),
            &f.path("work-b"),
            Scope::Upgrade,
        )
        .unwrap();
        assert_eq!(entries(), before, "a check records nothing");
    }

    #[test]
    fn a_journal_for_another_install_does_not_block() {
        let f = Fixture::new();
        f.claim("work-a", Scope::Upgrade).unwrap();
        journal(
            &f.path("work-a"),
            Component::MariaDb,
            "switched",
            &f.path("elsewhere"),
        );
        f.claim("work-b", Scope::Upgrade).unwrap();
        // An unreadable journal can't be attributed, so it blocks.
        std::fs::write(
            f.path("work-a").join(Component::MariaDb.journal_file()),
            "broken",
        )
        .unwrap();
        assert!(f.claim("work-b", Scope::Upgrade).is_err());
    }

    #[test]
    fn local_domains_block_only_local_config_changes() {
        let f = Fixture::new();
        f.claim("work-a", Scope::LocalConfig).unwrap();
        let state = serde_json::json!({
            "xampp_root": f.path("xampp"),
            "sites": [{ "domain": "a.test", "folder": f.path("xampp"), "https": false, "added_at": chrono::Utc::now() }],
        });
        std::fs::write(
            f.path("work-a").join(crate::local_sites::STATE_FILE),
            serde_json::to_vec(&state).unwrap(),
        )
        .unwrap();
        assert!(
            crate::local_sites::load_state(&f.path("work-a")).is_some(),
            "fixture must parse"
        );
        let err = f
            .claim("work-b", Scope::LocalConfig)
            .unwrap_err()
            .to_string();
        assert!(err.contains("local domains"), "{err}");
        f.claim("work-b", Scope::Upgrade).unwrap();
    }

    #[test]
    fn a_deleted_work_folder_no_longer_blocks() {
        let f = Fixture::new();
        f.claim("work-a", Scope::Upgrade).unwrap();
        journal(
            &f.path("work-a"),
            Component::PhpMyAdmin,
            "switched",
            &f.path("xampp"),
        );
        std::fs::remove_dir_all(f.path("work-a")).unwrap();
        f.claim("work-b", Scope::Upgrade).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_work_folder_on_a_missing_drive_blocks_until_reconnected_or_its_entry_is_deleted() {
        let f = Fixture::new();
        f.claim("work-a", Scope::Upgrade).unwrap();
        // An entry for a work folder on a drive letter that isn't mounted.
        let missing = (b'D'..=b'Z')
            .map(|d| PathBuf::from(format!("{}:\\", d as char)))
            .find(|p| !p.exists())
            .expect("a free drive letter");
        let install = crate::safety_io::normalized(&f.path("xampp")).unwrap();
        let entry = Entry {
            xampp_root: install.clone(),
            work_root: missing.join("work"),
            registered_at: chrono::Utc::now(),
        };
        let file = f.path("registry").join(key(&install)).join("offline.json");
        std::fs::write(&file, serde_json::to_vec(&entry).unwrap()).unwrap();
        let err = f.claim("work-b", Scope::Upgrade).unwrap_err().to_string();
        assert!(err.contains("can't be reached"), "{err}");
        std::fs::remove_file(file).unwrap();
        f.claim("work-b", Scope::Upgrade).unwrap();
    }

    #[test]
    fn unreadable_component_and_local_state_never_disappear_from_other_work_folders() {
        let f = Fixture::new();
        f.claim("work-a", Scope::Upgrade).unwrap();
        for component in Component::all() {
            let path = f.path("work-a").join(component.journal_file());
            std::fs::create_dir(&path).unwrap(); // Deterministic read error, no ACL changes.
            assert!(f
                .claim("work-b", Scope::Upgrade)
                .unwrap_err()
                .to_string()
                .contains(component.journal_file()));
            std::fs::remove_dir(path).unwrap();
        }
        for file in [
            crate::local_sites::STATE_FILE,
            crate::local_https::STATE_FILE,
        ] {
            let path = f.path("work-a").join(file);
            std::fs::create_dir(&path).unwrap();
            assert!(f.claim("work-b", Scope::LocalConfig).is_err());
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, "corrupt JSON").unwrap();
            assert!(f.claim("work-b", Scope::LocalConfig).is_err());
            std::fs::remove_file(path).unwrap();
        }
        f.claim("work-b", Scope::LocalConfig).unwrap();
    }
}
