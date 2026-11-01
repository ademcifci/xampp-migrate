use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

fn default_allow_partial_backup() -> bool {
    false
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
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
    /// Must also set env XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 to mutate production paths.
    /// Never persisted to disk (see settings_store::save) so a restart always
    /// requires fresh opt-in rather than silently reloading "writes enabled".
    #[serde(default, skip_serializing)]
    pub allow_production_cutover: bool,
    /// Cold DB snapshot + httpd -t; optional env XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS=1.
    /// Never persisted to disk — see allow_production_cutover above.
    #[serde(default, skip_serializing)]
    pub allow_production_readonly_access: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            work_root: xampp_toolbox::default_work_root().to_string_lossy().into_owned(),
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
            allow_production_cutover: false,
            allow_production_readonly_access: false,
        }
    }
}

pub struct AppState {
    pub settings: Mutex<AppSettings>,
    /// In-memory only: never written to disk, gone when the app closes.
    pub authorization: Mutex<Option<xampp_toolbox::cutover_wizard::ProductionAuthorization>>,
    /// Set when automatic-upgrade folder inputs pass validation; cleared when settings change.
    pub validated_autopilot_production: Mutex<Option<PathBuf>>,
    /// Cancel flag of the job currently running, if any.
    pub current_job: Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>>,
}

impl AppState {
    pub fn work_root(&self) -> PathBuf {
        self.settings.lock().unwrap().work_root.clone().into()
    }

    pub fn xampp_root(&self) -> Option<PathBuf> {
        self.settings
            .lock()
            .unwrap()
            .xampp_root
            .clone()
            .map(PathBuf::from)
    }
}
