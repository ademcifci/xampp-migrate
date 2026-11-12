use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// Prefix for promote/assembly errors so the GUI can show a dedicated panel.
pub const HTDOCS_RECONCILE_LIMIT_PREFIX: &str = "HTDOCS_RECONCILE_LIMIT:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HtdocsReconcileLimitKind {
    Depth,
    FileCount,
}

#[derive(Debug, Clone, Serialize)]
pub struct HtdocsScanSummary {
    pub file_count: usize,
    pub max_depth_seen: usize,
    pub limits_depth: usize,
    pub limits_max_files: usize,
    pub over_depth_limit: bool,
    pub over_file_limit: bool,
}

impl HtdocsScanSummary {
    pub fn risk_label(&self) -> &'static str {
        if self.over_depth_limit || self.over_file_limit {
            "over_limit"
        } else if self.file_count > self.limits_max_files * 9 / 10
            || self.max_depth_seen > self.limits_depth.saturating_sub(2)
        {
            "near_limit"
        } else {
            "ok"
        }
    }
}

fn htdocs_limit_message(kind: HtdocsReconcileLimitKind, limit: usize, path: &Path) -> String {
    let what = match kind {
        HtdocsReconcileLimitKind::Depth => "depth",
        HtdocsReconcileLimitKind::FileCount => "file count",
    };
    format!(
        "{HTDOCS_RECONCILE_LIMIT_PREFIX} htdocs reconcile {what} limit ({limit}) exceeded at {}; \
         narrow the tree under production htdocs, re-run Assembly preview, and review the assembly \
         manifest. Raising XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH or XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES \
         weakens promote safety and is a last resort.",
        path.display()
    )
}

/// Count files and depth under `htdocs` up to `max_files + 1` (to detect over-limit).
pub fn scan_htdocs_for_promote(
    htdocs: &Path,
    max_depth: usize,
    max_files: usize,
) -> std::io::Result<HtdocsScanSummary> {
    if !htdocs.is_dir() {
        return Ok(HtdocsScanSummary {
            file_count: 0,
            max_depth_seen: 0,
            limits_depth: max_depth,
            limits_max_files: max_files,
            over_depth_limit: false,
            over_file_limit: false,
        });
    }
    let mut file_count = 0usize;
    let mut max_depth_seen = 0usize;
    let mut over_depth = false;
    let mut over_files = false;
    for entry in walkdir::WalkDir::new(htdocs).min_depth(1) {
        let entry = entry?;
        let depth = entry.depth();
        if depth > max_depth {
            over_depth = true;
            break;
        }
        max_depth_seen = max_depth_seen.max(depth);
        if entry.path_is_symlink() {
            return Err(std::io::Error::other(format!(
                "{HTDOCS_RECONCILE_LIMIT_PREFIX} reparse/symlink under htdocs needs explicit review: {}",
                entry.path().display()
            )));
        }
        if entry.file_type().is_file() {
            file_count += 1;
            if file_count > max_files {
                over_files = true;
                break;
            }
        }
    }
    Ok(HtdocsScanSummary {
        file_count,
        max_depth_seen,
        limits_depth: max_depth,
        limits_max_files: max_files,
        over_depth_limit: over_depth,
        over_file_limit: over_files,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InventoryEntry {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileInventory {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<InventoryEntry>,
    /// Schema 2: hashed critical MariaDB datadir files only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub critical_files: Vec<InventoryEntry>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub total_file_count: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub total_bytes: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl FileInventory {
    /// Bounded walk for large trees (e.g. `htdocs` reconcile before promote).
    pub fn capture_limited(
        root: &Path,
        max_depth: usize,
        max_files: usize,
    ) -> std::io::Result<Self> {
        let mut files = Vec::new();
        for entry in walkdir::WalkDir::new(root).min_depth(1) {
            crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
            let entry = entry?;
            if entry.depth() > max_depth {
                return Err(std::io::Error::other(htdocs_limit_message(
                    HtdocsReconcileLimitKind::Depth,
                    max_depth,
                    entry.path(),
                )));
            }
            if entry.path_is_symlink() {
                return Err(std::io::Error::other(format!(
                    "reparse/symlink entry needs explicit review: {}",
                    entry.path().display()
                )));
            }
            if !entry.file_type().is_file() {
                continue;
            }
            if files.len() >= max_files {
                return Err(std::io::Error::other(htdocs_limit_message(
                    HtdocsReconcileLimitKind::FileCount,
                    max_files,
                    root,
                )));
            }
            files.push(InventoryEntry {
                path: entry
                    .path()
                    .strip_prefix(root)
                    .map_err(std::io::Error::other)?
                    .to_owned(),
                bytes: entry.metadata()?.len(),
                sha256: crate::hash::sha256_file(entry.path())?,
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            schema_version: 1,
            files,
            critical_files: Vec::new(),
            total_file_count: 0,
            total_bytes: 0,
        })
    }

    /// Paths present under `production` that are missing or out of date under `preview`.
    pub fn htdocs_missing_from_preview(
        production_htdocs: &Path,
        preview_htdocs: &Path,
        max_depth: usize,
        max_files: usize,
    ) -> std::io::Result<Vec<PathBuf>> {
        let prod = Self::capture_limited(production_htdocs, max_depth, max_files)?;
        let preview = Self::capture_limited(preview_htdocs, max_depth, max_files)?;
        // Matched by path without regard to case, as Windows does: a folder
        // renamed only in case after the backup is the same folder.
        let key = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
        let preview: std::collections::HashMap<String, &InventoryEntry> =
            preview.files.iter().map(|p| (key(&p.path), p)).collect();
        let mut missing = Vec::new();
        for e in &prod.files {
            match preview.get(&key(&e.path)) {
                None => missing.push(e.path.clone()),
                Some(p) if p.bytes != e.bytes || p.sha256 != e.sha256 => {
                    missing.push(e.path.clone())
                }
                Some(_) => {}
            }
        }
        Ok(missing)
    }

    pub fn capture(root: &Path) -> std::io::Result<Self> {
        Self::capture_limited(root, usize::MAX, usize::MAX)
    }

    /// Inventory recorded after a cold DB snapshot. Full per-file hashing is
    /// opt-in via GUI settings or `XAMPP_TOOLBOX_FULL_SNAPSHOT_INVENTORY=1`.
    pub fn capture_for_cold_snapshot(root: &Path) -> std::io::Result<Self> {
        if full_snapshot_inventory_requested() {
            return Self::capture(root);
        }
        Self::capture_tiered_snapshot(root)
    }

    fn capture_tiered_snapshot(root: &Path) -> std::io::Result<Self> {
        let mut critical_files = Vec::new();
        let mut total_file_count = 0u64;
        let mut total_bytes = 0u64;
        for entry in walkdir::WalkDir::new(root).min_depth(1) {
            crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
            let entry = entry?;
            if entry.path_is_symlink() {
                return Err(std::io::Error::other(format!(
                    "reparse/symlink in cold snapshot tree: {}",
                    entry.path().display()
                )));
            }
            if !entry.file_type().is_file() {
                continue;
            }
            total_file_count += 1;
            let len = entry.metadata()?.len();
            total_bytes += len;
            let rel = entry
                .path()
                .strip_prefix(root)
                .map_err(std::io::Error::other)?;
            if is_critical_mariadb_snapshot_path(rel) {
                critical_files.push(InventoryEntry {
                    path: rel.to_owned(),
                    bytes: len,
                    sha256: crate::hash::sha256_file(entry.path())?,
                });
            }
        }
        critical_files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            schema_version: 2,
            files: Vec::new(),
            critical_files,
            total_file_count,
            total_bytes,
        })
    }

    pub fn verify(&self, root: &Path) -> std::io::Result<()> {
        match self.schema_version {
            1 => self.verify_full(root),
            2 => self.verify_tiered(root),
            other => Err(std::io::Error::other(format!(
                "unsupported file inventory version {other}"
            ))),
        }
    }

    fn verify_full(&self, root: &Path) -> std::io::Result<()> {
        let total = self.files.len();
        for (index, entry) in self.files.iter().enumerate() {
            crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
            let n = index + 1;
            if n == 1 || n == total || n % 5_000 == 0 {
                crate::jobs::report_progress(&format!(
                    "Verifying backed-up files {n} of {total}"
                ));
            }
            verify_entry(root, entry)?;
        }
        crate::jobs::report_progress("Checking backed-up file list matches the tree");
        let expected: std::collections::BTreeSet<_> =
            self.files.iter().map(|e| e.path.clone()).collect();
        let mut actual = std::collections::BTreeSet::new();
        let mut walked = 0u64;
        for entry in walkdir::WalkDir::new(root).min_depth(1) {
            crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
            let entry = entry?;
            if entry.path_is_symlink() {
                return Err(std::io::Error::other("unrecorded reparse point in backup"));
            }
            if entry.file_type().is_file() {
                walked += 1;
                if walked == 1 || walked.is_multiple_of(25_000) {
                    crate::jobs::report_progress(&format!(
                        "Listing backed-up files… {walked} so far"
                    ));
                }
                actual.insert(
                    entry
                        .path()
                        .strip_prefix(root)
                        .map_err(std::io::Error::other)?
                        .to_owned(),
                );
            }
        }
        if expected != actual {
            return Err(std::io::Error::other("backup file inventory changed"));
        }
        Ok(())
    }

    fn verify_tiered(&self, root: &Path) -> std::io::Result<()> {
        for entry in &self.critical_files {
            crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
            verify_entry(root, entry)?;
        }
        let (count, bytes) = count_files_and_bytes(root)?;
        if count != self.total_file_count || bytes != self.total_bytes {
            return Err(std::io::Error::other(format!(
                "cold snapshot file count or size changed (expected {} files / {} bytes, got {} / {})",
                self.total_file_count,
                self.total_bytes,
                count,
                bytes
            )));
        }
        Ok(())
    }

    /// Checks a copy of the backed-up subtree `prefix` (relative to the
    /// backup's `files` folder) at `dest` against the recorded hashes, so
    /// content consumed from the backup is verified as the copy that will
    /// actually be used. Returns how many files were checked. Only a full
    /// (schema 1) inventory records every file; otherwise nothing is checked.
    pub fn verify_copy_of(&self, prefix: &Path, dest: &Path) -> std::io::Result<usize> {
        let mut checked = 0;
        for entry in self.files.iter().filter(|e| e.path.starts_with(prefix)) {
            crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
            let rel = entry
                .path
                .strip_prefix(prefix)
                .map_err(std::io::Error::other)?;
            verify_entry(
                dest,
                &InventoryEntry {
                    path: rel.to_owned(),
                    bytes: entry.bytes,
                    sha256: entry.sha256.clone(),
                },
            )?;
            checked += 1;
        }
        Ok(checked)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::safety_io::atomic_write(path, &serde_json::to_vec_pretty(self)?)
    }
}

fn verify_entry(root: &Path, entry: &InventoryEntry) -> std::io::Result<()> {
    if entry.path.as_os_str().is_empty()
        || entry
            .path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(std::io::Error::other("unsafe relative inventory path"));
    }
    let path = root.join(&entry.path);
    if !crate::safety_io::normalized(&path)?.starts_with(crate::safety_io::normalized(root)?) {
        return Err(std::io::Error::other("inventory path leaves backup root"));
    }
    if std::fs::metadata(&path)?.len() != entry.bytes
        || crate::hash::sha256_file(&path)? != entry.sha256
    {
        return Err(std::io::Error::other(format!(
            "backup content changed: {}",
            entry.path.display()
        )));
    }
    Ok(())
}

fn count_files_and_bytes(root: &Path) -> std::io::Result<(u64, u64)> {
    let mut count = 0u64;
    let mut bytes = 0u64;
    for entry in walkdir::WalkDir::new(root).min_depth(1) {
        let entry = entry?;
        if entry.path_is_symlink() {
            return Err(std::io::Error::other("unrecorded reparse point in backup"));
        }
        if entry.file_type().is_file() {
            count += 1;
            bytes += entry.metadata()?.len();
            if count.is_multiple_of(25_000) {
                crate::jobs::report_progress(&format!(
                    "Counting backed-up files… {count} so far"
                ));
            }
        }
    }
    Ok((count, bytes))
}

fn is_critical_mariadb_snapshot_path(rel: &Path) -> bool {
    let name = rel.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if rel.components().count() == 1 {
        return name == "ibdata1" || name.starts_with("ib_logfile") || name == "aria_log_control";
    }
    if name == "db.opt" {
        return true;
    }
    name.ends_with(".ibd")
}

const FULL_SNAPSHOT_INVENTORY_ENV: &str = "XAMPP_TOOLBOX_FULL_SNAPSHOT_INVENTORY";

static FULL_SNAPSHOT_INVENTORY_SETTINGS: Mutex<Option<bool>> = Mutex::new(None);

/// Shared truthy check for `=1` / `=true` operator env vars.
pub(crate) fn operator_env_flag(var: &str) -> Option<bool> {
    match std::env::var(var) {
        Ok(v) => Some(v == "1" || v.eq_ignore_ascii_case("true")),
        Err(_) => None,
    }
}

pub fn set_full_snapshot_inventory_settings_override(enabled: bool) {
    if let Ok(mut guard) = FULL_SNAPSHOT_INVENTORY_SETTINGS.lock() {
        *guard = Some(enabled);
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct OperatorBoolSettingStatus {
    pub enabled: bool,
    pub from_env: bool,
}

pub fn full_snapshot_inventory_status() -> OperatorBoolSettingStatus {
    let from_env = operator_env_flag(FULL_SNAPSHOT_INVENTORY_ENV).is_some();
    OperatorBoolSettingStatus {
        enabled: full_snapshot_inventory_requested(),
        from_env,
    }
}

/// Default: critical MariaDB files only. Env or GUI can request a full per-file hash walk.
pub fn full_snapshot_inventory_requested() -> bool {
    if let Some(from_env) = operator_env_flag(FULL_SNAPSHOT_INVENTORY_ENV) {
        return from_env;
    }
    FULL_SNAPSHOT_INVENTORY_SETTINGS
        .lock()
        .ok()
        .and_then(|g| *g)
        .unwrap_or(false)
}

pub const HTDOCS_RECONCILE_DEFAULT_DEPTH: usize = 12;
pub const HTDOCS_RECONCILE_DEFAULT_MAX_FILES: usize = 100_000;
/// Upper bounds for values saved from the GUI settings (env is not capped).
pub const HTDOCS_RECONCILE_MAX_DEPTH_CAP: usize = 64;
pub const HTDOCS_RECONCILE_MAX_FILES_CAP: usize = 2_000_000;

static HTDOCS_RECONCILE_SETTINGS: Mutex<Option<(usize, usize)>> = Mutex::new(None);

/// Desktop app: sync limits from `xampp-toolbox-ui-settings.json` (ignored when env vars are set).
pub fn set_htdocs_reconcile_settings_override(depth: usize, max_files: usize) {
    if let Ok(mut guard) = HTDOCS_RECONCILE_SETTINGS.lock() {
        *guard = Some((depth, max_files));
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct HtdocsReconcileLimitsStatus {
    pub depth: usize,
    pub max_files: usize,
    pub depth_from_env: bool,
    pub max_files_from_env: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct OperatorSettingsStatus {
    pub htdocs: HtdocsReconcileLimitsStatus,
    pub full_snapshot_inventory: OperatorBoolSettingStatus,
    pub allow_remote_health_urls: OperatorBoolSettingStatus,
}

pub fn operator_settings_status() -> OperatorSettingsStatus {
    OperatorSettingsStatus {
        htdocs: htdocs_reconcile_limits_status(),
        full_snapshot_inventory: full_snapshot_inventory_status(),
        allow_remote_health_urls: crate::health::allow_remote_health_urls_status(),
    }
}

pub fn htdocs_reconcile_limits_status() -> HtdocsReconcileLimitsStatus {
    let depth_from_env = std::env::var("XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .is_some();
    let max_files_from_env = std::env::var("XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .is_some();
    let (depth, max_files) = htdocs_reconcile_limits();
    HtdocsReconcileLimitsStatus {
        depth,
        max_files,
        depth_from_env,
        max_files_from_env,
    }
}

pub fn validate_htdocs_reconcile_settings(depth: usize, max_files: usize) -> Result<(), String> {
    if depth == 0 || depth > HTDOCS_RECONCILE_MAX_DEPTH_CAP {
        return Err(format!(
            "htdocs reconcile depth must be between 1 and {HTDOCS_RECONCILE_MAX_DEPTH_CAP}"
        ));
    }
    if max_files == 0 || max_files > HTDOCS_RECONCILE_MAX_FILES_CAP {
        return Err(format!(
            "htdocs reconcile max files must be between 1 and {HTDOCS_RECONCILE_MAX_FILES_CAP}"
        ));
    }
    Ok(())
}

/// Defaults: depth 12, max 100_000 files. Override with
/// `XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH` / `XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES`, or GUI
/// settings when env is unset.
pub fn htdocs_reconcile_limits() -> (usize, usize) {
    let settings_depth = HTDOCS_RECONCILE_SETTINGS
        .lock()
        .ok()
        .and_then(|g| g.map(|(d, _)| d));
    let settings_max_files = HTDOCS_RECONCILE_SETTINGS
        .lock()
        .ok()
        .and_then(|g| g.map(|(_, f)| f));
    let depth = std::env::var("XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH")
        .ok()
        .and_then(|s| s.parse().ok())
        .or(settings_depth)
        .unwrap_or(HTDOCS_RECONCILE_DEFAULT_DEPTH);
    let max_files = std::env::var("XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES")
        .ok()
        .and_then(|s| s.parse().ok())
        .or(settings_max_files)
        .unwrap_or(HTDOCS_RECONCILE_DEFAULT_MAX_FILES);
    (depth, max_files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_checked_against_the_recorded_subtree_hashes() {
        let dir = std::env::temp_dir().join(format!("inv-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (files, dest) = (dir.join("files"), dir.join("dest"));
        std::fs::create_dir_all(files.join("htdocs/site")).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(files.join("htdocs/site/a.txt"), "aaaa").unwrap();
        std::fs::write(files.join("htdocs/other.txt"), "zz").unwrap();
        let inv = FileInventory::capture(&files).unwrap();
        std::fs::write(dest.join("a.txt"), "aaaa").unwrap();
        let prefix = Path::new("htdocs").join("site");
        assert_eq!(inv.verify_copy_of(&prefix, &dest).unwrap(), 1);
        // Same size, different bytes.
        std::fs::write(dest.join("a.txt"), "aaab").unwrap();
        assert!(inv.verify_copy_of(&prefix, &dest).is_err());
        std::fs::remove_file(dest.join("a.txt")).unwrap();
        assert!(inv.verify_copy_of(&prefix, &dest).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tiered_snapshot_hashes_critical_root_files() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("xampp-inv-tiered-{nanos}"));
        std::fs::create_dir_all(root.join("mydb")).unwrap();
        std::fs::write(root.join("ibdata1"), b"data").unwrap();
        std::fs::write(root.join("mydb").join("db.opt"), b"opt").unwrap();
        std::fs::write(root.join("mydb").join("table.ibd"), b"big").unwrap();
        let inv = FileInventory::capture_for_cold_snapshot(&root).unwrap();
        assert_eq!(inv.schema_version, 2);
        assert_eq!(inv.total_file_count, 3);
        assert_eq!(inv.critical_files.len(), 3);
        inv.verify(&root).unwrap();
        std::fs::write(root.join("mydb").join("table.ibd"), b"changed").unwrap();
        assert!(inv.verify(&root).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn htdocs_reconcile_detects_same_size_content_drift() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("xampp-inv-htdocs-{nanos}"));
        let prod = base.join("prod");
        let preview = base.join("preview");
        std::fs::create_dir_all(&prod).unwrap();
        std::fs::create_dir_all(&preview).unwrap();
        std::fs::write(prod.join("same.txt"), b"aaaa").unwrap();
        std::fs::write(preview.join("same.txt"), b"bbbb").unwrap();
        let missing =
            FileInventory::htdocs_missing_from_preview(&prod, &preview, 12, 100_000).unwrap();
        assert_eq!(missing, vec![PathBuf::from("same.txt")]);
        // A folder renamed only in case is the same folder on Windows.
        std::fs::write(preview.join("same.txt"), b"aaaa").unwrap();
        std::fs::create_dir_all(prod.join("Site")).unwrap();
        std::fs::create_dir_all(preview.join("site")).unwrap();
        std::fs::write(prod.join("Site").join("a.php"), b"x").unwrap();
        std::fs::write(preview.join("site").join("a.php"), b"x").unwrap();
        assert!(
            FileInventory::htdocs_missing_from_preview(&prod, &preview, 12, 100_000)
                .unwrap()
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn depth_limit_fails_instead_of_skipping() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("xampp-inv-depth-{nanos}"));
        let deep = root.join("a").join("b").join("c").join("d");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("x.txt"), b"x").unwrap();
        let err = FileInventory::capture_limited(&root, 2, 100).unwrap_err();
        assert!(
            err.to_string().contains(HTDOCS_RECONCILE_LIMIT_PREFIX),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn restore_env(key: &str, saved: Option<String>) {
        match saved {
            Some(v) => std::env::set_var(key, v),
            None => {
                std::env::remove_var(key);
            }
        }
    }

    #[test]
    fn full_snapshot_inventory_gui_then_env_precedence() {
        const KEY: &str = FULL_SNAPSHOT_INVENTORY_ENV;
        let saved = std::env::var(KEY).ok();
        std::env::remove_var(KEY);
        set_full_snapshot_inventory_settings_override(true);
        assert!(full_snapshot_inventory_requested());
        std::env::set_var(KEY, "0");
        assert!(!full_snapshot_inventory_requested());
        set_full_snapshot_inventory_settings_override(false);
        restore_env(KEY, saved);
    }

    #[test]
    fn htdocs_limits_gui_then_env_precedence() {
        const DEPTH_KEY: &str = "XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH";
        const FILES_KEY: &str = "XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES";
        let saved_depth = std::env::var(DEPTH_KEY).ok();
        let saved_files = std::env::var(FILES_KEY).ok();
        std::env::remove_var(DEPTH_KEY);
        std::env::remove_var(FILES_KEY);
        set_htdocs_reconcile_settings_override(24, 250_000);
        let (d, f) = htdocs_reconcile_limits();
        assert_eq!(d, 24);
        assert_eq!(f, 250_000);

        set_htdocs_reconcile_settings_override(16, 120_000);
        std::env::set_var(DEPTH_KEY, "20");
        let (d, f) = htdocs_reconcile_limits();
        assert_eq!(d, 20);
        assert_eq!(f, 120_000);

        set_htdocs_reconcile_settings_override(
            HTDOCS_RECONCILE_DEFAULT_DEPTH,
            HTDOCS_RECONCILE_DEFAULT_MAX_FILES,
        );
        restore_env(DEPTH_KEY, saved_depth);
        restore_env(FILES_KEY, saved_files);
    }
}
