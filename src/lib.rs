pub mod apache_smoke;
pub mod autopilot;
pub mod audit;
pub mod backup;
pub mod config_diff;
pub mod config_pack;
pub mod component_version;
pub mod component_swap;
pub mod phpmyadmin_update;
pub mod cutover;
pub mod cutover_wizard;
pub mod discover;
pub mod diagnostics;
pub mod disk;
pub mod elevation;
pub mod install_registry;
pub mod isolate;
pub mod error;
pub mod hash;
pub mod health;
pub mod local_https;
pub mod local_sites;
pub mod local_config;
pub mod jobs;
pub mod manifest;
pub mod mariadb_update;
pub mod phase;
pub mod php_update;
pub mod path_defaults;
pub mod path_rewrite;
pub mod plan;
pub mod ports;
pub mod production_backup;
pub mod production_endpoints;
pub mod prepare;
pub mod production_config;
pub mod recovery_copy;
pub mod rehearse;
pub mod release;
pub mod release_discovery;
pub mod services;
pub mod wp_config;
pub mod wordpress_rollout;
pub mod stage;
pub mod test_db;
pub mod update_check;
pub mod verify;
pub mod wordpress;
pub mod work_root_guard;
pub mod safety_io;
pub mod file_inventory;
pub mod owned_process;
pub mod platform;
mod test_secret;

pub use error::{MigrateError, Result};

use std::path::PathBuf;

/// Default workspace on Windows (`%LOCALAPPDATA%\xampp-toolbox-work`).
pub fn default_work_root() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local).join("xampp-toolbox-work");
    }
    PathBuf::from(r"C:\xampp-toolbox-work")
}

pub use backup::{LatestBackupPolicy, resolve_latest_backup, resolve_latest_backup_migrate};
pub use path_defaults::{
    default_config_target_root, default_rollback_root, resolve_rollback_root,
    suggest_rollback_root,
};
