use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::hash::sha256_file;
use crate::manifest::{BackupManifest, FileCopySummary};

const VERIFY_CACHE_VERSION: u32 = 2;
const VERIFY_CACHE_FILE: &str = "verify-cache.json";

/// How thoroughly the backed-up site files were checked this time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyKind {
    /// Every backed-up file was read and hashed against the inventory.
    Full,
    /// Paths, sizes and modification times were compared with what the last
    /// full verification recorded (files whose metadata changed were
    /// re-hashed). Same-size corruption that keeps its timestamp is only
    /// found by a full verification.
    Quick,
}

/// A backed-up file's metadata as of the last full verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileMeta {
    path: std::path::PathBuf,
    bytes: u64,
    /// Nanoseconds since the Unix epoch; 0 when the platform gave none
    /// (such a file is always re-hashed).
    mtime_ns: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VerifyCache {
    version: u32,
    manifest_sha256: String,
    inventory_sha256: String,
    integrity_ok: bool,
    summary: String,
    full_install: bool,
    /// When the last FULL verification finished.
    verified_at: DateTime<Utc>,
    /// `files/` as of that full verification.
    #[serde(default)]
    file_meta: Vec<FileMeta>,
}

fn mtime_ns(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos().min(u64::MAX as u128) as u64)
}

fn snapshot_file_meta(files_root: &Path) -> std::io::Result<Vec<FileMeta>> {
    let mut out = Vec::new();
    if !files_root.is_dir() {
        return Ok(out);
    }
    for entry in walkdir::WalkDir::new(files_root).min_depth(1) {
        let entry = entry?;
        if entry.path_is_symlink() {
            return Err(std::io::Error::other("unrecorded reparse point in backup"));
        }
        if entry.file_type().is_file() {
            let meta = entry.metadata()?;
            out.push(FileMeta {
                path: entry
                    .path()
                    .strip_prefix(files_root)
                    .map_err(std::io::Error::other)?
                    .to_owned(),
                bytes: meta.len(),
                mtime_ns: mtime_ns(&meta),
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Compares the backed-up files with what the last full verification
/// recorded, without hashing files whose size and modification time are
/// unchanged. A missing, new, unreadable or resized file fails; a file whose
/// timestamp changed is re-hashed against the inventory. The same walk counts
/// files and folders against what robocopy reported (see
/// [`recheck_copied_files`]), so the tree is only walked once.
fn quick_files_check(
    backup_dir: &Path,
    cache: &VerifyCache,
    fc: &FileCopySummary,
) -> Result<(), String> {
    use std::collections::HashMap;
    crate::jobs::report_progress("Checking backed-up files");
    let files_root = backup_dir.join("files");
    let inventory = std::fs::read(backup_dir.join("file-inventory.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<crate::file_inventory::FileInventory>(&raw).ok())
        .ok_or_else(|| "file inventory is missing or unreadable".to_string())?;
    if inventory.schema_version != 1 {
        return Err("file inventory has no per-file hashes to check against".into());
    }
    let recorded: HashMap<&Path, &FileMeta> = cache
        .file_meta
        .iter()
        .map(|m| (m.path.as_path(), m))
        .collect();
    let hashes: HashMap<&Path, &crate::file_inventory::InventoryEntry> = inventory
        .files
        .iter()
        .map(|e| (e.path.as_path(), e))
        .collect();
    let mut seen = 0usize;
    let mut dirs = 0u64;
    for entry in walkdir::WalkDir::new(&files_root).min_depth(1) {
        crate::jobs::check_cancelled().map_err(|e| e.to_string())?;
        let entry = entry.map_err(|e| format!("a backed-up file can't be read: {e}"))?;
        if entry.path_is_symlink() {
            return Err("unrecorded reparse point in backup".into());
        }
        if entry.file_type().is_dir() {
            dirs += 1;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        seen += 1;
        if seen.is_multiple_of(25_000) {
            crate::jobs::report_progress(&format!("Checking backed-up files… {seen} so far"));
        }
        let rel = entry
            .path()
            .strip_prefix(&files_root)
            .map_err(|e| e.to_string())?;
        let shown = rel.display();
        let meta = entry
            .metadata()
            .map_err(|e| format!("{shown} can't be read: {e}"))?;
        let Some(before) = recorded.get(rel) else {
            return Err(format!(
                "{shown} was not in the backup when it was verified"
            ));
        };
        if meta.len() != before.bytes {
            return Err(format!("backup content changed: {shown} (size)"));
        }
        if before.mtime_ns == 0 || mtime_ns(&meta) != before.mtime_ns {
            let expected = hashes
                .get(rel)
                .ok_or_else(|| format!("{shown} is not in the file inventory"))?;
            let actual = crate::hash::sha256_file(entry.path())
                .map_err(|e| format!("{shown} can't be read: {e}"))?;
            if !actual.eq_ignore_ascii_case(&expected.sha256) {
                return Err(format!("backup content changed: {shown}"));
            }
        }
    }
    if seen != recorded.len() {
        return Err(format!(
            "{} missing since the last full verification",
            crate::plural(recorded.len().saturating_sub(seen), "backed-up file")
        ));
    }
    if fc.files_copied.is_some_and(|n| (seen as u64) < n) {
        return Err("fewer backed-up files than the backup copied".into());
    }
    if fc.dirs_copied.is_some_and(|n| dirs < n) {
        return Err("fewer backed-up folders than the backup copied".into());
    }
    Ok(())
}

fn verify_cache_path(backup_dir: &Path) -> std::path::PathBuf {
    backup_dir.join(VERIFY_CACHE_FILE)
}

fn backup_inventory_fingerprint(backup_dir: &Path) -> Option<(String, String)> {
    let manifest = backup_dir.join("backup-manifest.json");
    let inventory = backup_dir.join("file-inventory.json");
    if !manifest.is_file() || !inventory.is_file() {
        return None;
    }
    let manifest_sha = sha256_file(&manifest).ok()?;
    let inventory_sha = sha256_file(&inventory).ok()?;
    Some((manifest_sha, inventory_sha))
}

fn load_verify_cache(backup_dir: &Path) -> Option<VerifyCache> {
    let raw = std::fs::read(verify_cache_path(backup_dir)).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn cache_matches(backup_dir: &Path, cache: &VerifyCache) -> bool {
    if cache.version != VERIFY_CACHE_VERSION {
        return false;
    }
    backup_inventory_fingerprint(backup_dir).is_some_and(|(m, i)| {
        m.eq_ignore_ascii_case(&cache.manifest_sha256)
            && i.eq_ignore_ascii_case(&cache.inventory_sha256)
    })
}

fn write_verify_cache(
    backup_dir: &Path,
    integrity_ok: bool,
    summary: &str,
    full_install: bool,
) -> std::io::Result<()> {
    let (manifest_sha256, inventory_sha256) = match backup_inventory_fingerprint(backup_dir) {
        Some(f) => f,
        None => return Ok(()),
    };
    // Taken right after a full verification passed, so it describes the
    // content that was just hashed. If it can't be read, record nothing: the
    // next check then has no baseline and does a full verification.
    let file_meta = match snapshot_file_meta(&backup_dir.join("files")) {
        Ok(m) => m,
        Err(_) => return Ok(()),
    };
    let cache = VerifyCache {
        version: VERIFY_CACHE_VERSION,
        manifest_sha256,
        inventory_sha256,
        integrity_ok,
        summary: summary.to_string(),
        full_install,
        verified_at: Utc::now(),
        file_meta,
    };
    let path = verify_cache_path(backup_dir);
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&cache)?)
}

/// Whether a backup still passes verification without re-hashing every file.
/// Used when resuming preparation: a quick check (paths, sizes and
/// modification times against the last full verification; changed files are
/// re-hashed). Falls back to a full check when there is no usable baseline.
pub fn backup_still_verified(backup_dir: &Path, allow_partial: bool) -> bool {
    let key = memo_key(backup_dir, Some(allow_partial));
    if let Some(k) = &key {
        if memo_get(k).is_some() {
            return true;
        }
    }
    let ok = backup_still_verified_now(backup_dir, allow_partial);
    if let (true, Some(k)) = (ok, key) {
        memo_put(k, None);
    }
    ok
}

fn backup_still_verified_now(backup_dir: &Path, allow_partial: bool) -> bool {
    if let Some(cache) = load_verify_cache(backup_dir) {
        if cache.integrity_ok && cache_matches(backup_dir, &cache) {
            let manifest = match BackupManifest::load(backup_dir) {
                Ok(m) => m,
                Err(_) => return false,
            };
            if let Some(fc) = manifest.file_copy.as_ref() {
                if quick_files_check(backup_dir, &cache, fc).is_err() {
                    return false;
                }
            }
            if manifest.databases.is_empty()
                && manifest.scope == crate::manifest::BackupScope::AllDatabases
            {
                return false;
            }
            if manifest.install_snapshot.database_discovery_error.is_some() {
                return false;
            }
            // SQL exports can change without touching the inventory fingerprint;
            // re-check hashes only (fast).
            for rec in manifest.databases.iter().filter(|r| r.success) {
                let sql_path = backup_dir.join(&rec.sql_file);
                match sha256_file(&sql_path) {
                    Ok(hash) if hash.eq_ignore_ascii_case(&rec.sha256) => {}
                    _ => return false,
                }
            }
            if cache.summary.contains("VERIFICATION FAILED") && !allow_partial {
                return false;
            }
            return cache.integrity_ok
                && cache.full_install
                && (!cache.summary.contains("PARTIAL") || allow_partial);
        }
    }
    verify_backup_inner(backup_dir, false).usable_for_full_upgrade(allow_partial)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct VerifyReport {
    pub backup_dir: String,
    pub summary: String,
    pub database_checks: Vec<DatabaseCheck>,
    pub file_copy_ok: Option<bool>,
    pub integrity_ok: bool,
    pub errors: Vec<String>,
    /// The backup set out to hold the whole install (every database,
    /// accounts and grants included, and the file copy).
    #[serde(default)]
    pub full_install: bool,
    /// Databases confirmed-corrupt and deliberately left out (see
    /// `BackupScope::FullExceptConfirmedCorrupt`). Empty for every other
    /// scope. Surfaced so a Pass on this backup never silently hides that
    /// some databases have no backup.
    #[serde(default)]
    pub excluded_databases: Vec<String>,
    /// Whether the site files were fully hashed this time or quick-checked
    /// against the last full verification.
    pub check_kind: VerifyKind,
    /// When every backed-up file was last hashed against the inventory.
    /// `None` when that has not succeeded.
    pub last_full_verification: Option<DateTime<Utc>>,
    /// What a clean result does not prove (the backup is taken while the
    /// server runs). Shown with the result, never counted as an error.
    #[serde(default)]
    pub caveats: Vec<String>,
}

impl VerifyReport {
    /// What staging and a full upgrade need: a full-install backup whose
    /// contents check out, with failed exports only when the operator
    /// accepted a partial backup. A database-only, selected-database or older
    /// backup never qualifies, whatever its integrity.
    pub fn usable_for_full_upgrade(&self, allow_partial: bool) -> bool {
        self.integrity_ok && self.full_install && (self.errors.is_empty() || allow_partial)
    }

    /// Why [`usable_for_full_upgrade`](Self::usable_for_full_upgrade) is false.
    pub fn full_upgrade_refusal(&self) -> String {
        if !self.full_install {
            format!(
                "{} isn't a full-install backup ({}); run a full backup (all databases and the file copy) and verify it",
                self.backup_dir, self.summary
            )
        } else if self.errors.is_empty() {
            self.summary.clone()
        } else {
            self.errors.join("; ")
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DatabaseCheck {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

/// Routine check, used by resumes and eligibility checks. When a full
/// verification has already passed, the site files get a quick check against
/// it (see [`VerifyKind::Quick`]) rather than a re-read of every file; the
/// report says which happened. Use [`verify_backup_full`] for fresh evidence.
pub fn verify_backup(backup_dir: &Path) -> VerifyReport {
    let key = memo_key(backup_dir, None);
    if let Some(Some(report)) = key.as_ref().and_then(memo_get) {
        return report;
    }
    let report = verify_backup_inner(backup_dir, false);
    if let (true, Some(k)) = (report.integrity_ok && report.errors.is_empty(), key) {
        memo_put(k, Some(report.clone()));
    }
    report
}

type MemoKey = (std::path::PathBuf, String, String, Option<bool>);
type Memo = std::collections::HashMap<MemoKey, Option<VerifyReport>>;

thread_local! {
    static PASSED: std::cell::RefCell<Option<Memo>> = const { std::cell::RefCell::new(None) };
}

/// Restores the previous memo (usually none) when the scope ends, panic or not.
struct ReuseGuard(Option<Memo>);

impl Drop for ReuseGuard {
    fn drop(&mut self) {
        PASSED.with(|p| *p.borrow_mut() = self.0.take());
    }
}

/// Within `f`, a passed routine backup check is remembered and reused while
/// the backup's manifest and inventory hashes stay the same. Why this is safe:
/// the run holds the work-root and production operation locks for the whole
/// drive, so this app can't change the backup mid-drive; the checks before
/// stopping production and before promote run outside this scope and stay
/// fresh. Failures are never remembered; the full verification never is.
pub fn reuse_passed_checks<T>(f: impl FnOnce() -> T) -> T {
    let _guard = ReuseGuard(PASSED.with(|p| p.borrow_mut().replace(Memo::new())));
    f()
}

fn memo_key(backup_dir: &Path, allow_partial: Option<bool>) -> Option<MemoKey> {
    if PASSED.with(|p| p.borrow().is_none()) {
        return None;
    }
    let (m, i) = backup_inventory_fingerprint(backup_dir)?;
    let dir = crate::safety_io::normalized(backup_dir).ok()?;
    Some((dir, m, i, allow_partial))
}

fn memo_get(key: &MemoKey) -> Option<Option<VerifyReport>> {
    PASSED.with(|p| p.borrow().as_ref()?.get(key).cloned())
}

fn memo_put(key: MemoKey, report: Option<VerifyReport>) {
    PASSED.with(|p| {
        if let Some(map) = p.borrow_mut().as_mut() {
            map.insert(key, report);
        }
    });
}

/// Reads and hashes every backed-up file against the inventory, then
/// refreshes the baseline later quick checks compare against. Can take a long
/// time on a large install.
pub fn verify_backup_full(backup_dir: &Path) -> VerifyReport {
    verify_backup_inner(backup_dir, true)
}

fn verify_backup_inner(backup_dir: &Path, full: bool) -> VerifyReport {
    let mut errors = Vec::new();
    let manifest = match BackupManifest::load(backup_dir) {
        Ok(m) => m,
        Err(e) => {
            return VerifyReport {
                backup_dir: backup_dir.display().to_string(),
                summary: "MANIFEST MISSING".into(),
                database_checks: Vec::new(),
                file_copy_ok: None,
                integrity_ok: false,
                errors: vec![e],
                full_install: false,
                excluded_databases: Vec::new(),
                check_kind: VerifyKind::Full,
                last_full_verification: None,
                caveats: Vec::new(),
            };
        }
    };

    let mut database_checks = Vec::new();
    let sql_to_verify = manifest.databases.iter().filter(|r| r.success).count();
    let mut sql_verified = 0usize;
    for rec in &manifest.databases {
        if !rec.success {
            database_checks.push(DatabaseCheck {
                name: rec.name.clone(),
                ok: false,
                detail: rec
                    .error
                    .clone()
                    .unwrap_or_else(|| "export failed at backup time".into()),
            });
            continue;
        }
        let sql_path = backup_dir.join(&rec.sql_file);
        let safe = !rec.sql_file.as_os_str().is_empty()
            && rec
                .sql_file
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            && crate::safety_io::normalized(&sql_path)
                .ok()
                .zip(crate::safety_io::normalized(backup_dir).ok())
                .is_some_and(|(p, root)| p.starts_with(root));
        if !safe {
            database_checks.push(DatabaseCheck {
                name: rec.name.clone(),
                ok: false,
                detail: "unsafe SQL path in backup manifest".into(),
            });
            continue;
        }
        if !sql_path.is_file() {
            database_checks.push(DatabaseCheck {
                name: rec.name.clone(),
                ok: false,
                detail: format!("missing file {}", sql_path.display()),
            });
            continue;
        }
        let len = std::fs::metadata(&sql_path).map(|m| m.len()).unwrap_or(0);
        if len != rec.bytes {
            database_checks.push(DatabaseCheck {
                name: rec.name.clone(),
                ok: false,
                detail: format!("size mismatch: expected {} got {}", rec.bytes, len),
            });
            continue;
        }
        sql_verified += 1;
        crate::jobs::report_progress(&format!(
            "Verifying SQL export {sql_verified} of {sql_to_verify}: {}",
            rec.name
        ));
        match sha256_file(&sql_path) {
            Ok(hash) if hash.eq_ignore_ascii_case(&rec.sha256) => {
                database_checks.push(DatabaseCheck {
                    name: rec.name.clone(),
                    ok: true,
                    detail: format!("{} bytes, sha256 ok", rec.bytes),
                });
            }
            Ok(hash) => {
                database_checks.push(DatabaseCheck {
                    name: rec.name.clone(),
                    ok: false,
                    detail: format!("sha256 mismatch (got {hash})"),
                });
            }
            Err(e) => {
                database_checks.push(DatabaseCheck {
                    name: rec.name.clone(),
                    ok: false,
                    detail: e.to_string(),
                });
            }
        }
    }

    if let Some(fc) = &manifest.file_copy {
        // A count that wasn't read can't rule out failed files: the file
        // inventory is taken from the copy, so it can't show them either.
        if fc.files_failed.is_none() {
            errors.push(
                "robocopy's summary wasn't readable when this backup was made, so files that failed to copy can't be ruled out; take a new backup".into(),
            );
        }
        let failed = fc.files_failed.unwrap_or(0);
        if failed > 0 {
            let log = backup_dir.join(&fc.log_path);
            let log_safe = !fc.log_path.as_os_str().is_empty()
                && fc
                    .log_path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                && crate::safety_io::normalized(&log)
                    .ok()
                    .zip(crate::safety_io::normalized(backup_dir).ok())
                    .is_some_and(|(p, root)| p.starts_with(root));
            if log_safe {
                errors.push(format!(
                    "robocopy failed to copy {} during backup; see {}",
                    crate::plural(failed as usize, "file"),
                    log.display()
                ));
            } else {
                errors.push(format!(
                    "robocopy failed to copy {} during backup; see the robocopy log in the backup folder",
                    crate::plural(failed as usize, "file")
                ));
            }
        }
    }

    crate::jobs::report_progress("Verifying file backup (inventory and file counts)");
    let file_verify_used_cache = std::cell::Cell::new(false);
    // Why a file check refused (which file, how): the report would otherwise
    // only say that integrity "could not be established".
    let file_details = std::cell::RefCell::new(Vec::<String>::new());
    let file_copy_ok = manifest.file_copy.as_ref().map(|fc| {
        let log = backup_dir.join(&fc.log_path);
        let log_safe = !fc.log_path.as_os_str().is_empty()
            && fc
                .log_path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            && crate::safety_io::normalized(&log)
                .ok()
                .zip(crate::safety_io::normalized(backup_dir).ok())
                .is_some_and(|(p, root)| p.starts_with(root));
        if !log_safe || !log.is_file() || fc.exit_code >= 8 || fc.files_failed != Some(0) {
            return false;
        }
        if !full {
            if let Some(cache) = load_verify_cache(backup_dir) {
                if cache.integrity_ok && cache_matches(backup_dir, &cache) {
                    // A mismatch is a refusal, not a cue to trust the cache.
                    // The quick walk also does the file and folder recount.
                    if let Err(e) = quick_files_check(backup_dir, &cache, fc) {
                        file_details.borrow_mut().push(e);
                        return false;
                    }
                    file_verify_used_cache.set(true);
                    return true;
                }
            }
        }
        if !recheck_copied_files(backup_dir, fc) {
            return false;
        }
        let inventory = std::fs::read(backup_dir.join("file-inventory.json"))
            .ok()
            .and_then(|raw| {
                serde_json::from_slice::<crate::file_inventory::FileInventory>(&raw).ok()
            });
        // Legacy backups remain inspectable, but counts cannot establish
        // integrity. Take a new inventory-backed backup before staging.
        match inventory {
            Some(inventory) => match inventory.verify(&backup_dir.join("files")) {
                Ok(_) => true,
                Err(e) => {
                    file_details.borrow_mut().push(e.to_string());
                    false
                }
            },
            None => {
                file_details
                    .borrow_mut()
                    .push("file-inventory.json is missing or unreadable".into());
                false
            }
        }
    });

    if manifest.databases.is_empty() {
        if let Some(err) = &manifest.install_snapshot.database_discovery_error {
            errors.push(format!(
                "backup manifest contains no database export records (database discovery failed: {err})"
            ));
        } else if manifest.scope == crate::manifest::BackupScope::AllDatabases {
            // A whole-server backup always exports at least `mysql`
            // (accounts and grants); none at all means the listing was
            // empty, not that the server was.
            errors.push(
                "backup set out to export every database but holds no database exports (not even the `mysql` \
                 accounts and grants); create a fresh backup"
                    .into(),
            );
        }
        // Else: database discovery succeeded and genuinely found none — not a failure,
        // consistent with BackupManifest::summary_label()'s "NO DATABASE EXPORTS" state.
    }
    if database_checks.iter().any(|c| !c.ok) {
        errors.push("one or more database exports failed verification".into());
    }
    if file_copy_ok == Some(false) {
        let detail = file_details.borrow().join("; ");
        let generic = "file-copy integrity could not be established: missing inventory (legacy backup), unreadable/changed files, missing log, or failed copy; create a fresh backup";
        errors.push(if detail.is_empty() {
            generic.into()
        } else {
            format!("{generic}. Found: {detail}")
        });
    }

    let summary = if !errors.is_empty() {
        "VERIFICATION FAILED"
    } else if !manifest.is_complete() {
        "PARTIAL BACKUP VERIFIED"
    } else if manifest.scope == crate::manifest::BackupScope::Unrecorded {
        "OLDER BACKUP VERIFIED (accounts and grants not included)"
    } else if manifest.scope == crate::manifest::BackupScope::SelectedDatabases {
        "SELECTED DATABASES VERIFIED (not a full backup)"
    } else if manifest.scope == crate::manifest::BackupScope::FullExceptConfirmedCorrupt {
        "COMPLETE BACKUP VERIFIED (confirmed-corrupt databases excluded)"
    } else if manifest.file_copy.is_none() {
        "DATABASES-ONLY BACKUP VERIFIED (no file copy)"
    } else {
        "COMPLETE BACKUP VERIFIED"
    };

    // Not a partial backup that "allow partial" may accept: it holds no
    // database data at all.
    let no_exports_for_all_databases = manifest.databases.is_empty()
        && manifest.scope == crate::manifest::BackupScope::AllDatabases;
    let integrity_ok = file_copy_ok != Some(false)
        && !no_exports_for_all_databases
        && manifest.install_snapshot.database_discovery_error.is_none()
        && manifest.databases.iter().filter(|r| r.success).all(|r| {
            database_checks
                .iter()
                .any(|check| check.name == r.name && check.ok)
        });
    if integrity_ok && file_copy_ok == Some(true) && !file_verify_used_cache.get() {
        let _ = write_verify_cache(backup_dir, true, summary, manifest.is_full_install_scope());
    }
    let excluded_databases =
        if manifest.scope == crate::manifest::BackupScope::FullExceptConfirmedCorrupt {
            manifest.excluded_databases.clone()
        } else {
            Vec::new()
        };
    let (check_kind, last_full_verification) = if file_verify_used_cache.get() {
        (
            VerifyKind::Quick,
            load_verify_cache(backup_dir).map(|c| c.verified_at),
        )
    } else {
        // The date the baseline recorded, so a later quick check reports the
        // very same one.
        (
            VerifyKind::Full,
            integrity_ok
                .then(|| load_verify_cache(backup_dir).map(|c| c.verified_at))
                .flatten()
                .or_else(|| integrity_ok.then(Utc::now)),
        )
    };
    VerifyReport {
        backup_dir: backup_dir.display().to_string(),
        summary: summary.to_string(),
        database_checks,
        file_copy_ok,
        integrity_ok,
        errors,
        full_install: manifest.is_full_install_scope(),
        excluded_databases,
        check_kind,
        last_full_verification,
        caveats: if manifest.databases.is_empty() && manifest.file_copy.is_none() {
            Vec::new()
        } else {
            vec![crate::backup::HOT_BACKUP_NOTE.to_string()]
        },
    }
}

/// Re-walks the backed-up `files/` tree and compares actual file/dir counts
/// against what robocopy reported at backup time. Catches deletion or
/// truncation of the copied tree after the fact; the original exit-code
/// check alone would stay green even if the tree was later gutted.
fn recheck_copied_files(backup_dir: &Path, fc: &FileCopySummary) -> bool {
    crate::jobs::report_progress("Recounting backed-up files");
    let files_root = backup_dir.join("files");
    if !files_root.is_dir() {
        // robocopy reported success but there's nothing to show for it.
        return fc.files_copied.unwrap_or(0) == 0 && fc.dirs_copied.unwrap_or(0) == 0;
    }

    let mut actual_files = 0u64;
    let mut actual_dirs = 0u64;
    for entry in walkdir::WalkDir::new(&files_root)
        .min_depth(1)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.file_type().is_dir() {
            actual_dirs += 1;
        } else if entry.file_type().is_file() {
            actual_files += 1;
            if actual_files.is_multiple_of(25_000) {
                crate::jobs::report_progress(&format!(
                    "Recounting backed-up files… {actual_files} so far"
                ));
            }
        }
    }

    if let Some(expected) = fc.files_copied {
        if actual_files < expected {
            return false;
        }
    }
    if let Some(expected) = fc.dirs_copied {
        if actual_dirs < expected {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use std::path::PathBuf;

    use crate::discover::XamppInstall;
    use crate::manifest::{BackupManifest, FileCopySummary};

    #[test]
    fn verify_cache_skips_rehash_when_unchanged() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-verify-cache-{nanos}"));
        std::fs::create_dir_all(dir.join("files")).unwrap();
        std::fs::create_dir_all(dir.join("sql")).unwrap();
        std::fs::write(dir.join("files/sample.txt"), b"data").unwrap();
        std::fs::write(dir.join("sql/mysql.sql"), b"dump").unwrap();
        let sql_hash = crate::hash::sha256_file(&dir.join("sql/mysql.sql")).unwrap();
        let root = PathBuf::from(r"C:\fake-xampp");
        let manifest = BackupManifest {
            schema_version: BackupManifest::SCHEMA_VERSION,
            created_at: Utc::now(),
            xampp_root: root.clone(),
            install_snapshot: XamppInstall {
                root: root.clone(),
                apache: None,
                mysql: None,
                php: None,
                htdocs: root.join("htdocs"),
                services: Vec::new(),
                detected_databases: Vec::new(),
                database_discovery_error: None,
            },
            databases: vec![crate::manifest::DatabaseExportRecord {
                name: "mysql".into(),
                sql_file: PathBuf::from("sql/mysql.sql"),
                bytes: 4,
                sha256: sql_hash,
                success: true,
                error: None,
            }],
            excluded_databases: Vec::new(),
            file_copy: Some(FileCopySummary {
                tool: "robocopy".into(),
                exit_code: 1,
                log_path: PathBuf::from("robocopy.log"),
                dirs_copied: Some(0),
                files_copied: Some(1),
                files_skipped: Some(0),
                files_failed: Some(0),
                htdocs_links: Vec::new(),
            }),
            notes: Vec::new(),
            scope: crate::manifest::BackupScope::AllDatabases,
        };
        manifest.save(&dir).unwrap();
        std::fs::write(dir.join("robocopy.log"), "fixture").unwrap();
        let inv = crate::file_inventory::FileInventory::capture(&dir.join("files")).unwrap();
        inv.save(&dir.join("file-inventory.json")).unwrap();
        let first = verify_backup(&dir);
        assert!(first.integrity_ok, "{:?}", first);
        assert_eq!(first.file_copy_ok, Some(true), "{:?}", first);
        assert!(verify_cache_path(&dir).is_file());
        let second = verify_backup(&dir);
        assert!(second.integrity_ok);
        assert!(backup_still_verified(&dir, false));
    }

    /// A verified full-install backup with the given site files. Returns the
    /// backup folder (removed by the caller).
    fn verified_backup(tag: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-verify-{tag}-{nanos}"));
        std::fs::create_dir_all(dir.join("files")).unwrap();
        std::fs::create_dir_all(dir.join("sql")).unwrap();
        for (name, bytes) in files {
            let path = dir.join("files").join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        std::fs::write(dir.join("sql/mysql.sql"), b"dump").unwrap();
        let sql_hash = crate::hash::sha256_file(&dir.join("sql/mysql.sql")).unwrap();
        let root = PathBuf::from(r"C:\fake-xampp");
        let manifest = BackupManifest {
            schema_version: BackupManifest::SCHEMA_VERSION,
            created_at: Utc::now(),
            xampp_root: root.clone(),
            install_snapshot: XamppInstall {
                root: root.clone(),
                apache: None,
                mysql: None,
                php: None,
                htdocs: root.join("htdocs"),
                services: Vec::new(),
                detected_databases: Vec::new(),
                database_discovery_error: None,
            },
            databases: vec![crate::manifest::DatabaseExportRecord {
                name: "mysql".into(),
                sql_file: PathBuf::from("sql/mysql.sql"),
                bytes: 4,
                sha256: sql_hash,
                success: true,
                error: None,
            }],
            excluded_databases: Vec::new(),
            file_copy: Some(FileCopySummary {
                tool: "robocopy".into(),
                exit_code: 1,
                log_path: PathBuf::from("robocopy.log"),
                dirs_copied: Some(0),
                files_copied: Some(files.len() as u64),
                files_skipped: Some(0),
                files_failed: Some(0),
                htdocs_links: Vec::new(),
            }),
            notes: Vec::new(),
            scope: crate::manifest::BackupScope::AllDatabases,
        };
        manifest.save(&dir).unwrap();
        std::fs::write(dir.join("robocopy.log"), "fixture").unwrap();
        let inv = crate::file_inventory::FileInventory::capture(&dir.join("files")).unwrap();
        inv.save(&dir.join("file-inventory.json")).unwrap();
        let first = verify_backup(&dir);
        assert!(first.usable_for_full_upgrade(false), "{first:?}");
        assert_eq!(first.check_kind, VerifyKind::Full);
        dir
    }

    fn set_mtime(path: &Path, to: std::time::SystemTime) {
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(to)
            .unwrap();
    }

    fn routine_refuses(dir: &Path) {
        let report = verify_backup(dir);
        assert!(!report.usable_for_full_upgrade(false), "{report:?}");
        assert!(!backup_still_verified(dir, false));
    }

    #[test]
    fn quick_check_refuses_a_truncated_backed_up_file() {
        let dir = verified_backup("trunc", &[("sample.txt", b"original site file")]);
        std::fs::write(dir.join("files/sample.txt"), b"").unwrap();
        routine_refuses(&dir);
        assert!(!verify_backup_full(&dir).usable_for_full_upgrade(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_check_refuses_a_swapped_path_with_the_same_counts() {
        let dir = verified_backup("swap", &[("a.txt", b"aaaa"), ("b.txt", b"bbbb")]);
        std::fs::remove_file(dir.join("files/b.txt")).unwrap();
        std::fs::write(dir.join("files/c.txt"), b"bbbb").unwrap();
        routine_refuses(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_check_refuses_a_missing_file_with_the_counts_kept_by_an_extra_one() {
        let dir = verified_backup("missing", &[("a.txt", b"aaaa"), ("sub/b.txt", b"bbbb")]);
        std::fs::remove_file(dir.join("files/sub/b.txt")).unwrap();
        routine_refuses(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_walk_also_enforces_the_robocopy_file_and_folder_counts() {
        let dir = verified_backup("counts", &[("a.txt", b"aaaa")]);
        let cache = load_verify_cache(&dir).unwrap();
        let mut fc = BackupManifest::load(&dir).unwrap().file_copy.unwrap();
        assert!(quick_files_check(&dir, &cache, &fc).is_ok());
        fc.dirs_copied = Some(1);
        assert!(quick_files_check(&dir, &cache, &fc).is_err());
        fc.dirs_copied = Some(0);
        fc.files_copied = Some(2);
        assert!(quick_files_check(&dir, &cache, &fc).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reused_passes_hit_inside_the_scope_only_and_failures_are_not_kept() {
        let dir = verified_backup("reuse", &[("a.txt", b"aaaa")]);
        let file = dir.join("files/a.txt");
        reuse_passed_checks(|| {
            assert!(backup_still_verified(&dir, false));
            assert!(verify_backup(&dir).usable_for_full_upgrade(false));
            std::fs::write(&file, b"aaaaa").unwrap();
            // Remembered: the size change isn't seen again inside the scope.
            assert!(backup_still_verified(&dir, false));
            assert!(verify_backup(&dir).usable_for_full_upgrade(false));
        });
        assert!(!backup_still_verified(&dir, false));
        // A failure isn't remembered: restore the file inside a new scope.
        reuse_passed_checks(|| {
            assert!(!backup_still_verified(&dir, false));
            std::fs::write(&file, b"aaaa").unwrap();
            assert!(backup_still_verified(&dir, false));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_changed_manifest_is_a_reuse_miss() {
        let dir = verified_backup("reuse-fp", &[("a.txt", b"aaaa")]);
        reuse_passed_checks(|| {
            assert!(backup_still_verified(&dir, false));
            std::fs::write(dir.join("files/a.txt"), b"aaaaa").unwrap();
            let mut manifest = BackupManifest::load(&dir).unwrap();
            manifest.notes.push("changed".into());
            manifest.save(&dir).unwrap();
            assert!(!backup_still_verified(&dir, false));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_check_rehashes_a_same_size_change_with_a_new_timestamp() {
        let dir = verified_backup("retime", &[("a.txt", b"aaaa")]);
        let file = dir.join("files/a.txt");
        std::fs::write(&file, b"zzzz").unwrap();
        set_mtime(
            &file,
            std::time::SystemTime::now() + std::time::Duration::from_secs(3600),
        );
        routine_refuses(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_touched_but_unchanged_file_passes_the_quick_check_after_a_rehash() {
        let dir = verified_backup("touch", &[("a.txt", b"aaaa")]);
        set_mtime(
            &dir.join("files/a.txt"),
            std::time::SystemTime::now() + std::time::Duration::from_secs(3600),
        );
        let report = verify_backup(&dir);
        assert!(report.usable_for_full_upgrade(false), "{report:?}");
        assert_eq!(report.check_kind, VerifyKind::Quick);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The disclosed limit: same size, same timestamp. Routine checks keep
    /// their qualified historical result and say so; a full verification (the
    /// explicit action) rejects it.
    #[test]
    fn same_size_same_timestamp_corruption_is_found_only_by_the_full_verification() {
        let dir = verified_backup("silent", &[("a.txt", b"aaaa")]);
        let file = dir.join("files/a.txt");
        let stamp = std::fs::metadata(&file).unwrap().modified().unwrap();
        std::fs::write(&file, b"zzzz").unwrap();
        set_mtime(&file, stamp);

        let routine = verify_backup(&dir);
        assert!(routine.usable_for_full_upgrade(false), "{routine:?}");
        assert_eq!(routine.check_kind, VerifyKind::Quick);
        assert!(routine.last_full_verification.is_some());

        let full = verify_backup_full(&dir);
        assert!(!full.usable_for_full_upgrade(false), "{full:?}");
        assert_eq!(full.check_kind, VerifyKind::Full);
        assert!(full.last_full_verification.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unchanged_backup_reports_a_quick_check_and_the_last_full_date() {
        let dir = verified_backup("unchanged", &[("a.txt", b"aaaa")]);
        let full_at = verify_backup_full(&dir).last_full_verification.unwrap();
        let routine = verify_backup(&dir);
        assert_eq!(routine.check_kind, VerifyKind::Quick);
        // The routine check must not claim a fresh full verification.
        assert_eq!(routine.last_full_verification, Some(full_at));
        assert!(backup_still_verified(&dir, false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cache_from_before_file_metadata_was_recorded_forces_a_full_check() {
        let dir = verified_backup("oldcache", &[("a.txt", b"aaaa")]);
        let mut cache = load_verify_cache(&dir).unwrap();
        cache.version = 1;
        cache.file_meta.clear();
        std::fs::write(verify_cache_path(&dir), serde_json::to_vec(&cache).unwrap()).unwrap();
        std::fs::write(dir.join("files/a.txt"), b"").unwrap();
        routine_refuses(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_fails_when_robocopy_reported_failed_files() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-verify-failed-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let root = PathBuf::from(r"C:\fake-xampp");
        let manifest = BackupManifest {
            schema_version: BackupManifest::SCHEMA_VERSION,
            created_at: Utc::now(),
            xampp_root: root.clone(),
            install_snapshot: XamppInstall {
                root: root.clone(),
                apache: None,
                mysql: None,
                php: None,
                htdocs: root.join("htdocs"),
                services: Vec::new(),
                detected_databases: Vec::new(),
                database_discovery_error: None,
            },
            databases: Vec::new(),
            excluded_databases: Vec::new(),
            file_copy: Some(FileCopySummary {
                tool: "robocopy".into(),
                exit_code: 1,
                log_path: PathBuf::from("robocopy.log"),
                dirs_copied: Some(1),
                files_copied: Some(1),
                files_skipped: Some(0),
                files_failed: Some(2),
                htdocs_links: Vec::new(),
            }),
            notes: Vec::new(),
            scope: crate::manifest::BackupScope::AllDatabases,
        };
        manifest.save(&dir).unwrap();
        std::fs::write(dir.join("robocopy.log"), "fixture").unwrap();

        let report = verify_backup(&dir);
        assert_eq!(report.file_copy_ok, Some(false));
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.contains("failed to copy 2 files")),
            "{:?}",
            report.errors
        );

        // A summary that wasn't read when the backup was made is no proof
        // that nothing failed.
        let mut unread = manifest;
        if let Some(fc) = unread.file_copy.as_mut() {
            fc.files_failed = None;
        }
        unread.save(&dir).unwrap();
        let report = verify_backup(&dir);
        assert_eq!(report.file_copy_ok, Some(false));
        assert!(!report.integrity_ok || !report.errors.is_empty());
        assert!(
            report.errors.iter().any(|e| e.contains("wasn't readable")),
            "{:?}",
            report.errors
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Audit 2026-11-06: mysql.exe missing → empty listing → a full backup
    /// with no exports was reported "COMPLETE BACKUP VERIFIED" and
    /// `usable_for_full_upgrade`, even with partial backups allowed.
    #[test]
    fn a_whole_server_backup_without_any_database_export_fails_verification() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-verify-empty-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let root = PathBuf::from(r"C:\fake-xampp");
        let manifest = BackupManifest {
            schema_version: BackupManifest::SCHEMA_VERSION,
            created_at: Utc::now(),
            xampp_root: root.clone(),
            install_snapshot: XamppInstall {
                root: root.clone(),
                apache: None,
                mysql: None,
                php: None,
                htdocs: root.join("htdocs"),
                services: Vec::new(),
                detected_databases: Vec::new(),
                database_discovery_error: None,
            },
            databases: Vec::new(),
            excluded_databases: Vec::new(),
            file_copy: None,
            notes: Vec::new(),
            scope: crate::manifest::BackupScope::AllDatabases,
        };
        manifest.save(&dir).unwrap();

        let report = verify_backup(&dir);
        assert_ne!(report.summary, "COMPLETE BACKUP VERIFIED");
        assert!(!report.integrity_ok, "{report:?}");
        assert!(
            !report.usable_for_full_upgrade(true),
            "allowing partial backups must not accept an empty one"
        );
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.contains("no database exports")),
            "{:?}",
            report.errors
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_file_check_names_the_file_it_found_wrong() {
        let dir = verified_backup("detail", &[("sample.txt", b"original site file")]);
        std::fs::write(dir.join("files/sample.txt"), b"").unwrap();
        // Routine (quick) check, and the full one: both say which file.
        for report in [verify_backup(&dir), verify_backup_full(&dir)] {
            let text = report.errors.join(" | ");
            assert!(
                text.contains("could not be established") && text.contains("sample.txt"),
                "{text}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clean_result_still_says_the_backup_was_taken_while_the_server_ran() {
        let dir = verified_backup("caveat", &[("sample.txt", b"site file")]);
        let report = verify_backup(&dir);
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(
            report
                .caveats
                .iter()
                .any(|c| c.contains("not point-in-time consistent")),
            "{:?}",
            report.caveats
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
