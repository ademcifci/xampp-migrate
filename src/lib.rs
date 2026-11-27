#![cfg_attr(test, allow(clippy::disallowed_methods))]
pub mod apache_php_preload;
pub mod apache_smoke;
pub mod audit;
pub mod autopilot;
pub mod backup;
pub mod carry_forward;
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
pub mod file_inventory;
pub mod hash;
pub mod health;
pub mod htdocs_links;
pub mod install_registry;
pub mod isolate;
pub mod jobs;
pub mod keep_awake;
pub mod local_config;
pub mod local_http;
pub mod local_https;
pub mod local_sites;
pub mod manifest;
pub mod mariadb_update;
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
pub mod services;
pub mod stage;
pub mod test_db;
mod test_secret;
pub mod update_check;
pub mod verify;
pub mod wordpress;
pub mod wordpress_rollout;
pub mod work_root_guard;
pub mod wp_config;

pub use error::{MigrateError, Result};

use std::path::PathBuf;

/// Default workspace on Windows (`%LOCALAPPDATA%\xampp-toolbox-work`).
pub fn default_work_root() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local).join("xampp-toolbox-work");
    }
    PathBuf::from(r"C:\xampp-toolbox-work")
}

pub use backup::{resolve_latest_backup, resolve_latest_backup_migrate, LatestBackupPolicy};
pub use path_defaults::{
    default_config_target_root, default_rollback_root, resolve_rollback_root, suggest_rollback_root,
};
