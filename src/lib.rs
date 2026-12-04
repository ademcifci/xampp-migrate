#![cfg_attr(test, allow(clippy::disallowed_methods))]
pub mod apache_php_preload;
pub mod apache_smoke;
pub mod audit;
pub mod autopilot;
pub mod backup;
pub mod carry_forward;
pub mod component_power;
pub mod component_service;
pub mod component_swap;
pub mod component_version;
pub mod config_diff;
pub mod config_pack;
pub mod current_stack;
pub mod cutover;
pub mod cutover_wizard;
pub mod diagnostics;
pub mod discover;
pub mod disk;
pub mod elevation;
pub mod error;
pub mod extra_components;
pub mod failure_logs;
pub mod file_inventory;
pub mod filezilla_update;
pub mod hash;
pub mod health;
pub mod htdocs_links;
pub mod ini_edit;
pub mod install_registry;
pub mod isolate;
pub mod jobs;
pub mod keep_awake;
pub mod local_config;
pub mod local_http;
pub mod local_https;
pub mod local_sites;
pub mod log_viewer;
pub mod mailpit_update;
pub mod manifest;
pub mod mariadb_update;
pub mod module_process;
pub mod modules;
mod modules_tcp;
mod modules_tomcat;
pub mod owned_process;
pub mod path_defaults;
pub mod path_rewrite;
pub mod phase;
pub mod php_update;
pub mod phpmyadmin_update;
pub mod plan;
pub mod platform;
pub mod ports;
pub mod prepare;
pub mod production_backup;
pub mod production_config;
pub mod production_endpoints;
pub mod recovery_copy;
mod recovery_output;
pub mod rehearse;
pub mod release;
pub mod release_discovery;
pub mod safety_io;
pub mod service_setup;
pub mod services;
pub mod stage;
pub mod test_db;
mod test_secret;
pub mod tomcat_update;
pub mod update_check;
pub mod verify;
pub mod wordpress;
pub mod wordpress_rollout;
pub mod work_root_guard;
pub mod wp_config;

pub use error::{MigrateError, Result};

use std::path::PathBuf;

/// Default workspace: `%LOCALAPPDATA%\xampp-toolbox-work`.
///
/// Live operations refuse a work folder whose path isn't plain ASCII, so for
/// an account whose profile path isn't (an accented or non-Latin user name)
/// the default is `%ProgramData%\xampp-toolbox-work\<account SID>` instead:
/// per user, because ProgramData is machine-wide, and created private
/// (SYSTEM, Administrators and the account only) because its inherited
/// permissions let every user read and create folders there. An existing
/// non-ASCII `%LOCALAPPDATA%` work folder is kept, since it may hold an open
/// recovery journal; live operations then explain the refusal.
pub fn default_work_root() -> PathBuf {
    let program_data = std::env::var_os("ProgramData").map(PathBuf::from);
    let chosen = default_work_root_from(
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        program_data.clone(),
        safety_io::current_user_sid().ok(),
    );
    if let Some(program_data) = program_data {
        if chosen.starts_with(program_data.join("xampp-toolbox-work")) && !chosen.exists() {
            // Best effort: later operations report their own errors.
            let _ = safety_io::create_private_dir(&chosen, "the work folder");
        }
    }
    chosen
}

fn default_work_root_from(
    local_app_data: Option<PathBuf>,
    program_data: Option<PathBuf>,
    user_sid: Option<String>,
) -> PathBuf {
    let Some(local) = local_app_data else {
        return PathBuf::from(r"C:\xampp-toolbox-work");
    };
    let legacy = local.join("xampp-toolbox-work");
    if legacy.to_string_lossy().is_ascii() || legacy.exists() {
        return legacy;
    }
    if let (Some(program_data), Some(sid)) = (program_data, user_sid) {
        let per_user = program_data.join("xampp-toolbox-work").join(sid);
        if per_user.to_string_lossy().is_ascii() {
            return per_user;
        }
    }
    legacy
}

pub use backup::{resolve_latest_backup, resolve_latest_backup_migrate, LatestBackupPolicy};
pub use path_defaults::{
    default_config_target_root, default_rollback_root, resolve_rollback_root, suggest_rollback_root,
};

/// "1 site" / "3 sites": a count with its noun, for user-facing messages.
pub fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod plural_tests {
    #[test]
    fn counts_and_pluralises() {
        assert_eq!(super::plural(0, "site"), "0 sites");
        assert_eq!(super::plural(1, "site"), "1 site");
        assert_eq!(super::plural(2, "site"), "2 sites");
    }
}

#[cfg(test)]
mod default_work_root_tests {
    use super::default_work_root_from;
    use std::path::PathBuf;

    const SID: &str = "S-1-5-21-1-2-3-1001";

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xt-wr-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn accented(base: &std::path::Path) -> PathBuf {
        base.join(format!("M\u{fc}ller-{:08x}", rand::random::<u32>()))
    }

    #[test]
    fn ascii_local_app_data_is_used() {
        let base = scratch();
        let local = base.join("Local");
        let got =
            default_work_root_from(Some(local.clone()), Some(base.join("PD")), Some(SID.into()));
        assert_eq!(got, local.join("xampp-toolbox-work"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn non_ascii_local_app_data_falls_back_to_per_user_program_data() {
        let base = scratch();
        let pd = base.join("PD");
        let got = default_work_root_from(Some(accented(&base)), Some(pd.clone()), Some(SID.into()));
        assert_eq!(got, pd.join("xampp-toolbox-work").join(SID));
        assert!(got.to_string_lossy().is_ascii());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn existing_non_ascii_legacy_folder_is_kept() {
        let base = scratch();
        let local = accented(&base);
        let legacy = local.join("xampp-toolbox-work");
        std::fs::create_dir_all(&legacy).unwrap();
        let got = default_work_root_from(Some(local), Some(base.join("PD")), Some(SID.into()));
        assert_eq!(got, legacy);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unset_local_app_data_uses_c_drive() {
        let base = scratch();
        let got = default_work_root_from(None, Some(base.join("PD")), Some(SID.into()));
        assert_eq!(got, PathBuf::from(r"C:\xampp-toolbox-work"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn non_ascii_local_app_data_without_sid_keeps_legacy_path() {
        let base = scratch();
        let local = accented(&base);
        let got = default_work_root_from(Some(local.clone()), Some(base.join("PD")), None);
        assert_eq!(got, local.join("xampp-toolbox-work"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
