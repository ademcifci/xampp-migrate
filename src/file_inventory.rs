use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

mod hash_batch;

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
        "{HTDOCS_RECONCILE_LIMIT_PREFIX} htdocs reconcile {what} limit ({limit}) exceeded at {}. \
         Raise it in Settings → Promote / htdocs reconcile limits (the command-line tool reads \
         XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH and XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES), or move \
         unused sites out of htdocs, then re-run Assembly preview.",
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
            // Not followed, so its content is counted once, at the real path.
            if crate::htdocs_links::internal_link(htdocs, entry.path()).is_some() {
                continue;
            }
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

/// How often a long hashing walk reports that it is still running.
const HASH_PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

fn gb(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

fn mins_secs(d: std::time::Duration) -> String {
    let s = d.as_secs();
    format!("{}m {:02}s", s / 60, s % 60)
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
        Self::capture_walk(root, max_depth, max_files, false, None)
    }

    /// `carry_htdocs_links`: `root` is an `htdocs`, and a link in it to
    /// another of its folders is passed over (its content is listed through
    /// the real path; the promote makes the link again). Any other link is
    /// refused either way.
    ///
    /// `pass`: set for the htdocs check as (number of 2, what is read); its
    /// progress lines then name the pass and it reports totals at the end.
    fn capture_walk(
        root: &Path,
        max_depth: usize,
        max_files: usize,
        carry_htdocs_links: bool,
        pass: Option<(u32, &str)>,
    ) -> std::io::Result<Self> {
        let mut files = Vec::new();
        let mut batch_start = 0;
        let mut hashed_bytes = 0u64;
        let started = std::time::Instant::now();
        let (retries0, wait0) = crate::component_swap::lock_retry_totals();
        if let Some((n, what)) = pass {
            crate::jobs::report_progress(&format!(
                "Checking site files, pass {n} of 2 ({what}, {})",
                root.display()
            ));
        }
        // Hashing a large tree takes minutes; without a line now and then the
        // log and the progress panel look stuck (the promote's htdocs check
        // ran silent for over ten minutes with production stopped).
        let mut next_report = std::time::Instant::now() + HASH_PROGRESS_INTERVAL;
        for entry in walkdir::WalkDir::new(root).min_depth(1) {
            crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
            if std::time::Instant::now() >= next_report {
                next_report = std::time::Instant::now() + HASH_PROGRESS_INTERVAL;
                crate::jobs::report_progress(&match pass {
                    Some((n, what)) => {
                        let (retries, wait) = crate::component_swap::lock_retry_totals();
                        format!(
                        "Checking site files, pass {n} of 2 ({what}, {}): {} files, {}, {}, {} lock retries ({}s waiting)",
                        root.display(),
                        files.len(),
                        gb(hashed_bytes),
                        mins_secs(started.elapsed()),
                        retries - retries0,
                        (wait - wait0) / 1000
                    )
                    }
                    None => format!(
                        "Still hashing files in {} ({} so far)",
                        root.display(),
                        files.len()
                    ),
                });
            }
            let entry = entry?;
            if entry.depth() > max_depth {
                return Err(std::io::Error::other(htdocs_limit_message(
                    HtdocsReconcileLimitKind::Depth,
                    max_depth,
                    entry.path(),
                )));
            }
            if entry.path_is_symlink() {
                if carry_htdocs_links
                    && crate::htdocs_links::internal_link(root, entry.path()).is_some()
                {
                    continue;
                }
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
            let bytes = entry.metadata()?.len();
            hashed_bytes += bytes;
            files.push(InventoryEntry {
                path: entry
                    .path()
                    .strip_prefix(root)
                    .map_err(std::io::Error::other)?
                    .to_owned(),
                bytes,
                sha256: if pass.is_some() {
                    String::new()
                } else {
                    crate::hash::sha256_file(entry.path())?
                },
            });
            if pass.is_some() && files.len() - batch_start == hash_batch::BATCH_FILES {
                hash_batch::fill_hashes(root, &mut files[batch_start..])?;
                batch_start = files.len();
            }
        }
        if pass.is_some() {
            hash_batch::fill_hashes(root, &mut files[batch_start..])?;
        }
        if let Some((n, _)) = pass {
            let (retries, wait) = crate::component_swap::lock_retry_totals();
            let locks = if retries > retries0 {
                format!(
                    ", {} lock retries ({}s waiting)",
                    retries - retries0,
                    (wait - wait0) / 1000
                )
            } else {
                String::new()
            };
            crate::jobs::report_progress(&format!(
                "Pass {n} of 2 done: {} files, {}, {}{locks}",
                files.len(),
                gb(hashed_bytes),
                mins_secs(started.elapsed())
            ));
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
        if quick_htdocs_promote_check_requested() {
            return quick_htdocs_missing_from_preview(
                production_htdocs,
                preview_htdocs,
                max_depth,
                max_files,
            );
        }
        let prod = Self::capture_walk(
            production_htdocs,
            max_depth,
            max_files,
            true,
            Some((1, "current install")),
        )?;
        let preview = Self::capture_walk(
            preview_htdocs,
            max_depth,
            max_files,
            false,
            Some((2, "the copy")),
        )?;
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
                crate::jobs::report_progress(&format!("Verifying backed-up files {n} of {total}"));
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
                crate::jobs::report_progress(&format!("Counting backed-up files… {count} so far"));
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

/// A file's relative path as found, its size and its modified time.
type QuickEntry = (PathBuf, u64, Option<std::time::SystemTime>);

/// Size and modified time of every file under `root`, keyed by its relative
/// path in lower case. Same limits and reparse-point refusal as
/// [`FileInventory::capture_limited`], but no file is opened.
fn quick_listing(
    root: &Path,
    max_depth: usize,
    max_files: usize,
    carry_htdocs_links: bool,
) -> std::io::Result<std::collections::HashMap<String, QuickEntry>> {
    let mut files = std::collections::HashMap::new();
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
            if carry_htdocs_links
                && crate::htdocs_links::internal_link(root, entry.path()).is_some()
            {
                continue;
            }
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
        let rel = entry
            .path()
            .strip_prefix(root)
            .map_err(std::io::Error::other)?
            .to_owned();
        let meta = entry.metadata()?;
        let key = rel.to_string_lossy().replace('/', "\\").to_lowercase();
        files.insert(key, (rel, meta.len(), meta.modified().ok()));
    }
    Ok(files)
}

/// The copy keeps each file's modified time; file systems store it with
/// different precision, so two seconds apart still counts as the same.
const QUICK_CHECK_MTIME_TOLERANCE: std::time::Duration = std::time::Duration::from_secs(2);

fn same_mtime(a: Option<std::time::SystemTime>, b: Option<std::time::SystemTime>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            let apart = a.duration_since(b).unwrap_or_else(|e| e.duration());
            apart <= QUICK_CHECK_MTIME_TOLERANCE
        }
        // A time that can't be read proves nothing: treat as different.
        _ => false,
    }
}

/// The quick form of [`FileInventory::htdocs_missing_from_preview`]: a file
/// counts as copied when its size and modified time match. A file whose
/// content differs with both unchanged is not noticed.
fn quick_htdocs_missing_from_preview(
    production_htdocs: &Path,
    preview_htdocs: &Path,
    max_depth: usize,
    max_files: usize,
) -> std::io::Result<Vec<PathBuf>> {
    crate::jobs::report_progress(
        "Checking the copied htdocs against production (sizes and dates only, as chosen in Settings)",
    );
    let prod = quick_listing(production_htdocs, max_depth, max_files, true)?;
    let preview = quick_listing(preview_htdocs, max_depth, max_files, false)?;
    let mut missing: Vec<PathBuf> = prod
        .iter()
        .filter(|(key, (_, bytes, modified))| match preview.get(*key) {
            Some((_, p_bytes, p_modified)) => {
                p_bytes != bytes || !same_mtime(*p_modified, *modified)
            }
            None => true,
        })
        .map(|(_, (rel, _, _))| rel.clone())
        .collect();
    missing.sort();
    Ok(missing)
}

const QUICK_HTDOCS_PROMOTE_CHECK_ENV: &str = "XAMPP_TOOLBOX_QUICK_HTDOCS_PROMOTE_CHECK";

static QUICK_HTDOCS_PROMOTE_CHECK_SETTINGS: Mutex<Option<bool>> = Mutex::new(None);

pub fn set_quick_htdocs_promote_check_settings_override(enabled: bool) {
    if let Ok(mut guard) = QUICK_HTDOCS_PROMOTE_CHECK_SETTINGS.lock() {
        *guard = Some(enabled);
    }
}

/// The environment wins over the saved setting; neither set means off.
fn env_then_setting(from_env: Option<bool>, setting: Option<bool>) -> bool {
    from_env.or(setting).unwrap_or(false)
}

pub fn quick_htdocs_promote_check_status() -> OperatorBoolSettingStatus {
    OperatorBoolSettingStatus {
        enabled: quick_htdocs_promote_check_requested(),
        from_env: operator_env_flag(QUICK_HTDOCS_PROMOTE_CHECK_ENV).is_some(),
    }
}

/// Default: the promote hashes every htdocs file in production and in the
/// copy. Env or GUI can ask for the size-and-date comparison instead, which
/// shortens the downtime on a large htdocs.
pub fn quick_htdocs_promote_check_requested() -> bool {
    env_then_setting(
        operator_env_flag(QUICK_HTDOCS_PROMOTE_CHECK_ENV),
        QUICK_HTDOCS_PROMOTE_CHECK_SETTINGS
            .lock()
            .ok()
            .and_then(|g| *g),
    )
}

const KEEP_OLD_DASHBOARD_ENV: &str = "XAMPP_TOOLBOX_KEEP_OLD_DASHBOARD";

static KEEP_OLD_DASHBOARD_SETTINGS: Mutex<Option<bool>> = Mutex::new(None);

pub fn set_keep_old_dashboard_settings_override(enabled: bool) {
    if let Ok(mut guard) = KEEP_OLD_DASHBOARD_SETTINGS.lock() {
        *guard = Some(enabled);
    }
}

pub fn keep_old_dashboard_status() -> OperatorBoolSettingStatus {
    OperatorBoolSettingStatus {
        enabled: keep_old_dashboard_requested(),
        from_env: operator_env_flag(KEEP_OLD_DASHBOARD_ENV).is_some(),
    }
}

/// Default: a full upgrade installs the new version's `htdocs\dashboard`
/// (XAMPP's own start pages). Env or GUI can ask to keep the current one.
pub fn keep_old_dashboard_requested() -> bool {
    env_then_setting(
        operator_env_flag(KEEP_OLD_DASHBOARD_ENV),
        KEEP_OLD_DASHBOARD_SETTINGS.lock().ok().and_then(|g| *g),
    )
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

/// Depth costs nothing by itself (every walk is iterative), so the default
/// is the cap: real `node_modules` and Laravel `vendor` trees pass 12 levels.
pub const HTDOCS_RECONCILE_DEFAULT_DEPTH: usize = 64;
/// Bounds the outage the promote's htdocs check adds, and its memory (about
/// 0.5 KB per file across both listings). A developer's htdocs with a few
/// Node or Composer projects is commonly several hundred thousand files; the
/// preparation warns about this check; its duration cannot be predicted.
pub const HTDOCS_RECONCILE_DEFAULT_MAX_FILES: usize = 1_000_000;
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
    pub carry_kept_php_versions: OperatorBoolSettingStatus,
    pub backup_kept_php_versions: OperatorBoolSettingStatus,
    pub allow_end_of_life_php_installs: OperatorBoolSettingStatus,
    pub htdocs: HtdocsReconcileLimitsStatus,
    pub full_snapshot_inventory: OperatorBoolSettingStatus,
    pub quick_htdocs_promote_check: OperatorBoolSettingStatus,
    pub keep_old_dashboard: OperatorBoolSettingStatus,
    pub allow_remote_health_urls: OperatorBoolSettingStatus,
}

pub fn operator_settings_status() -> OperatorSettingsStatus {
    let [carry, backup, end_of_life] = crate::php_update::kept::settings_status();
    OperatorSettingsStatus {
        carry_kept_php_versions: carry,
        backup_kept_php_versions: backup,
        allow_end_of_life_php_installs: end_of_life,
        htdocs: htdocs_reconcile_limits_status(),
        full_snapshot_inventory: full_snapshot_inventory_status(),
        quick_htdocs_promote_check: quick_htdocs_promote_check_status(),
        keep_old_dashboard: keep_old_dashboard_status(),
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

/// Defaults: depth 64, max 1,000,000 files. Override with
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
    fn quick_htdocs_check_compares_sizes_and_dates_without_reading_content() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("xampp-inv-quick-{nanos}"));
        let prod = base.join("prod");
        let preview = base.join("preview");
        std::fs::create_dir_all(prod.join("Site")).unwrap();
        std::fs::create_dir_all(preview.join("site")).unwrap();
        let stamp = |path: &Path, secs: u64| {
            let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                .unwrap();
        };
        let t = 1_700_000_000;
        for (name, prod_body, preview_body, preview_time) in [
            // Same size and date: taken as copied (case of the folder aside).
            ("Site/same.php", "aaaa", "aaaa", Some(t + 1)),
            // Same size, later date: not the copy of this file.
            ("Site/touched.php", "aaaa", "bbbb", Some(t + 60)),
            ("Site/resized.php", "aaaa", "aaaaaa", Some(t)),
            ("Site/absent.php", "aaaa", "", None),
        ] {
            let p = prod.join(name);
            std::fs::write(&p, prod_body).unwrap();
            stamp(&p, t);
            if let Some(time) = preview_time {
                let p = preview.join(name.to_lowercase());
                std::fs::write(&p, preview_body).unwrap();
                stamp(&p, time);
            }
        }
        let missing = quick_htdocs_missing_from_preview(&prod, &preview, 12, 100).unwrap();
        assert_eq!(
            missing,
            ["absent.php", "resized.php", "touched.php"].map(|n| Path::new("Site").join(n))
        );
        // The limits still refuse instead of skipping.
        let err = quick_htdocs_missing_from_preview(&prod, &preview, 12, 2).unwrap_err();
        assert!(
            err.to_string().contains(HTDOCS_RECONCILE_LIMIT_PREFIX),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_environment_wins_over_the_saved_setting_and_the_default_is_off() {
        assert!(!env_then_setting(None, None));
        assert!(env_then_setting(None, Some(true)));
        assert!(!env_then_setting(Some(false), Some(true)));
        assert!(env_then_setting(Some(true), Some(false)));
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
