use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::settings_store;
use crate::sync_util::lock_cleared_on_poison;

fn default_allow_partial_backup() -> bool {
    false
}

fn default_htdocs_reconcile_depth() -> usize {
    xampp_toolbox::file_inventory::HTDOCS_RECONCILE_DEFAULT_DEPTH
}

fn default_htdocs_reconcile_max_files() -> usize {
    xampp_toolbox::file_inventory::HTDOCS_RECONCILE_DEFAULT_MAX_FILES
}

pub fn sync_operator_settings_from_settings(settings: &AppSettings) {
    xampp_toolbox::php_update::kept::set_settings_override(
        settings.carry_kept_php_versions,
        settings.backup_kept_php_versions,
        settings.allow_end_of_life_php_installs,
    );
    xampp_toolbox::file_inventory::set_htdocs_reconcile_settings_override(
        settings.htdocs_reconcile_depth,
        settings.htdocs_reconcile_max_files,
    );
    xampp_toolbox::file_inventory::set_full_snapshot_inventory_settings_override(
        settings.full_snapshot_inventory,
    );
    xampp_toolbox::file_inventory::set_quick_htdocs_promote_check_settings_override(
        settings.quick_htdocs_promote_check,
    );
    xampp_toolbox::file_inventory::set_keep_old_dashboard_settings_override(
        settings.keep_old_dashboard,
    );
    xampp_toolbox::health::set_allow_remote_health_urls_settings_override(
        settings.allow_remote_health_urls,
    );
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub carry_kept_php_versions: bool,
    #[serde(default)]
    pub backup_kept_php_versions: bool,
    #[serde(default)]
    pub allow_end_of_life_php_installs: bool,
    /// Opt-in: ask windows.php.net and mariadb.org for newer patches once per start.
    #[serde(default)]
    pub check_patch_releases: bool,
    pub work_root: String,
    pub xampp_root: Option<String>,
    pub staged_version: String,
    pub rollback_root: String,
    #[serde(default = "default_allow_partial_backup")]
    pub allow_partial_backup: bool,
    /// Empty = export all detected user databases
    #[serde(default)]
    pub backup_databases: Vec<String>,
    #[serde(default)]
    pub backup_exclude_databases: Vec<String>,
    #[serde(default)]
    pub skip_file_copy: bool,
    /// Local XAMPP ZIP for stage; empty = download official build
    #[serde(default)]
    pub stage_archive_path: String,
    #[serde(default)]
    pub skip_stage_backup_check: bool,
    /// Empty = the Apache/MySQL services registered for the XAMPP root
    /// (stock Apache2.4 + mysql only if none are found)
    #[serde(default)]
    pub service_backup_names: Vec<String>,
    /// PromoteTree's htdocs-resync and preview-to-production copies use
    /// robocopy /COPY:DATSO (preserves NTFS ACLs/ownership) instead of the
    /// default /COPY:DAT. Requires running elevated. Matches the CLI's
    /// `cutover wizard start --preserve-acls`.
    #[serde(default)]
    pub preserve_promote_acls: bool,
    /// Promote-time htdocs reconcile scan caps for this work folder (GUI). Ignored when the
    /// matching `XAMPP_TOOLBOX_HTDOCS_RECONCILE_*` env vars are set at process start.
    #[serde(default = "default_htdocs_reconcile_depth")]
    pub htdocs_reconcile_depth: usize,
    #[serde(default = "default_htdocs_reconcile_max_files")]
    pub htdocs_reconcile_max_files: usize,
    /// Cold datadir snapshot hashes every table file (slow). Env `XAMPP_TOOLBOX_FULL_SNAPSHOT_INVENTORY` wins at launch.
    #[serde(default)]
    pub full_snapshot_inventory: bool,
    /// Promote compares htdocs with its copy by size and date instead of hashing both (less
    /// downtime, weaker check). Env `XAMPP_TOOLBOX_QUICK_HTDOCS_PROMOTE_CHECK` wins at launch.
    #[serde(default)]
    pub quick_htdocs_promote_check: bool,
    /// A full upgrade keeps the current `htdocs\dashboard` instead of installing the new
    /// version's. Env `XAMPP_TOOLBOX_KEEP_OLD_DASHBOARD` wins at launch.
    #[serde(default)]
    pub keep_old_dashboard: bool,
    /// Health probes may use non-loopback hosts. Env `XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS` wins at launch.
    #[serde(default)]
    pub allow_remote_health_urls: bool,
    /// Must also set env XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 to mutate production paths.
    /// Sent to the UI (so a settings reload keeps the checkbox) but never
    /// persisted: settings_store strips it on save and clears it on load, so a
    /// restart always requires fresh opt-in rather than reloading "writes enabled".
    #[serde(default)]
    pub allow_production_cutover: bool,
    /// Cold DB snapshot + httpd -t; optional env XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS=1.
    /// Never persisted to disk — see allow_production_cutover above.
    #[serde(default)]
    pub allow_production_readonly_access: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            work_root: xampp_toolbox::default_work_root()
                .to_string_lossy()
                .into_owned(),
            xampp_root: None,
            staged_version: xampp_toolbox::release::suggest_staged_version(
                &xampp_toolbox::default_work_root(),
            ),
            rollback_root: String::new(),
            allow_partial_backup: false,
            backup_databases: Vec::new(),
            backup_exclude_databases: Vec::new(),
            skip_file_copy: false,
            stage_archive_path: String::new(),
            skip_stage_backup_check: false,
            service_backup_names: Vec::new(),
            preserve_promote_acls: false,
            htdocs_reconcile_depth: default_htdocs_reconcile_depth(),
            htdocs_reconcile_max_files: default_htdocs_reconcile_max_files(),
            full_snapshot_inventory: false,
            quick_htdocs_promote_check: false,
            keep_old_dashboard: false,
            carry_kept_php_versions: false,
            backup_kept_php_versions: false,
            allow_end_of_life_php_installs: false,
            check_patch_releases: false,
            allow_remote_health_urls: false,
            allow_production_cutover: false,
            allow_production_readonly_access: false,
        }
    }
}

pub struct AppState {
    pub logs: Arc<crate::log_viewer_state::Viewer>,
    pub settings: Mutex<AppSettings>,
    /// In-memory only: never written to disk, gone when the app closes.
    pub authorization: Mutex<Option<xampp_toolbox::cutover_wizard::ProductionAuthorization>>,
    /// Set when automatic-upgrade folder inputs pass validation; cleared when settings change.
    pub validated_autopilot_production: Mutex<Option<PathBuf>>,
    /// Cancel flag of the job currently running, if any.
    pub current_job: Mutex<Option<Arc<AtomicBool>>>,
}

impl AppState {
    /// Settings survive poison by reloading from disk when possible.
    pub(crate) fn lock_settings(&self) -> MutexGuard<'_, AppSettings> {
        match self.settings.lock() {
            Ok(guard) => guard,
            Err(poison) => {
                xampp_toolbox::diagnostics::record(
                    "mutex_poison_recovered",
                    "desktop",
                    "settings; reloaded from work-root file when available",
                );
                let mut guard = poison.into_inner();
                let work = guard.work_root.clone();
                if let Some(disk) = settings_store::load(&work) {
                    *guard = disk;
                }
                guard
            }
        }
    }

    pub(crate) fn lock_authorization(
        &self,
    ) -> MutexGuard<'_, Option<xampp_toolbox::cutover_wizard::ProductionAuthorization>> {
        lock_cleared_on_poison(&self.authorization)
    }

    pub(crate) fn lock_validated_autopilot(&self) -> MutexGuard<'_, Option<PathBuf>> {
        lock_cleared_on_poison(&self.validated_autopilot_production)
    }

    pub(crate) fn lock_current_job(&self) -> MutexGuard<'_, Option<Arc<AtomicBool>>> {
        lock_cleared_on_poison(&self.current_job)
    }

    pub fn work_root(&self) -> PathBuf {
        self.lock_settings().work_root.clone().into()
    }

    pub fn xampp_root(&self) -> Option<PathBuf> {
        let settings = self.lock_settings();
        let raw = settings
            .xampp_root
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())?;
        Some(PathBuf::from(raw))
    }
}
