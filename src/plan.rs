use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::discover::XamppInstall;
use crate::manifest::WorkspaceLayout;
use crate::phase::Phase;

/// User-editable scope produced after discovery (replaces static IN-SCOPE lists).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationPlan {
    pub xampp_root: String,
    pub work_root: String,
    pub target_xampp_version: Option<String>,
    pub include_databases: Vec<String>,
    pub exclude_databases: Vec<String>,
    pub wordpress_site_paths: Vec<String>,
    pub notes: Vec<String>,
}

impl MigrationPlan {
    pub fn from_install(install: &XamppInstall, work_root: &Path) -> Self {
        let wp = crate::discover::scan_wordpress_sites(&install.htdocs)
            .into_iter()
            .map(|p| p.display().to_string())
            .collect();

        let mut notes = vec![
            "Review include/exclude databases before backup.".into(),
            "After verify, run: stage → prepare → config-package.".into(),
        ];
        let cold_marker = work_root.join("mysql-data-recovery").join("ibdata1");
        if !cold_marker.is_file() {
            notes.push(
                "Before live cutover: take a cold MariaDB datadir snapshot (wizard Cold DB snapshot) \
                 into mysql-data-recovery/; promote does not replay SQL dumps alone."
                    .into(),
            );
        }

        Self {
            xampp_root: install.root.display().to_string(),
            work_root: work_root.display().to_string(),
            target_xampp_version: None,
            include_databases: install.detected_databases.clone(),
            exclude_databases: vec![
                "phpmyadmin".into(),
                "test".into(),
                "information_schema".into(),
                "mysql".into(),
                "performance_schema".into(),
            ],
            wordpress_site_paths: wp,
            notes,
        }
    }

    pub fn save(&self, work_root: &Path) -> std::io::Result<PathBuf> {
        let layout = WorkspaceLayout::new(work_root.to_path_buf());
        layout.ensure_dirs()?;
        let path = layout.work_root.join("migration-plan.json");
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, json)?;
        Ok(path)
    }

    pub fn load(work_root: &Path) -> Result<Self, String> {
        let path = work_root.join("migration-plan.json");
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("read {}: {}", path.display(), e))?;
        serde_json::from_str(&raw).map_err(|e| format!("parse plan: {e}"))
    }

    pub fn next_recommended_phase(&self) -> Phase {
        Phase::Backup
    }
}
