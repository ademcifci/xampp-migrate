use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{copy, Read};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::hash::sha256_file;
use crate::manifest::WorkspaceLayout;
use crate::release::{by_version, is_zip_magic};
use crate::verify::verify_backup;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageReport {
    pub created_at: chrono::DateTime<Utc>,
    pub version: String,
    pub archive_path: PathBuf,
    pub archive_bytes: u64,
    pub archive_sha256: String,
    pub stage_root: PathBuf,
    pub xampp_root: PathBuf,
    pub backup_dir: Option<PathBuf>,
    pub verify_summary: Option<String>,
    pub warnings: Vec<String>,
}

/// Written beside `xampp\` as the very last step of an extraction. A tree
/// without it (a kill, a reboot or antivirus ended the extraction part-way,
/// or an older build staged it) is never taken for a finished stage.
pub const STAGE_MARKER: &str = "stage-complete.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageMarker {
    pub version: String,
    pub archive_sha256: String,
    /// Entries in the archive that was extracted.
    pub entries: usize,
    pub completed_at: chrono::DateTime<Utc>,
}

/// Why `stage_xampp` (`staged\xampp-<version>\xampp`) can't be treated as a
/// finished stage; `None` when it can.
pub fn stage_incomplete_reason(stage_xampp: &Path) -> Option<String> {
    let Some(parent) = stage_xampp.parent() else {
        return Some("it has no parent folder".into());
    };
    let marker = parent.join(STAGE_MARKER);
    match std::fs::read(&marker) {
        Ok(bytes) => {
            if serde_json::from_slice::<StageMarker>(&bytes).is_err() {
                return Some(format!("its completion marker ({STAGE_MARKER}) is damaged"));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Some(format!(
                "it has no completion marker ({STAGE_MARKER}): staging may have been interrupted, \
                 or an older version of this app staged it"
            ));
        }
        Err(e) => {
            return Some(format!(
                "its completion marker ({STAGE_MARKER}) can't be read ({e})"
            ))
        }
    }
    if !stage_xampp.join("php").join("php.exe").is_file() {
        return Some("php/php.exe is missing".into());
    }
    None
}

pub fn stage_is_complete(stage_xampp: &Path) -> bool {
    stage_incomplete_reason(stage_xampp).is_none()
}

/// Refuses an unfinished or unmarked staged tree (see [`STAGE_MARKER`]).
pub fn require_complete_stage(stage_xampp: &Path) -> Result<()> {
    match stage_incomplete_reason(stage_xampp) {
        None => Ok(()),
        Some(why) => Err(MigrateError::GateBlocked(format!(
            "the staged XAMPP at {} isn't a finished stage: {why}. Stage it again (the CLI's `stage` \
             replaces an unfinished tree without --force) before going on",
            stage_xampp.display()
        ))),
    }
}

fn validate_release(release: &crate::release::XamppRelease) -> Result<()> {
    let version = &release.version;
    let prefix = format!("xampp-windows-x64-{version}-");
    let suffix = release
        .zip_name
        .strip_prefix(&prefix)
        .and_then(|s| s.strip_suffix(".zip"));
    let valid_version = version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    let valid_suffix = suffix.is_some_and(|s| {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    let url = format!(
        "https://downloads.sourceforge.net/project/xampp/XAMPP%20Windows/{version}/{}",
        release.zip_name
    );
    if !valid_version
        || !valid_suffix
        || release.download_url != url
        || release.expected_sha256.len() != 64
        || !release
            .expected_sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
    {
        return Err(MigrateError::GateBlocked(
            "invalid pinned XAMPP release name, URL or SHA-256".into(),
        ));
    }
    Ok(())
}

pub struct StageOptions {
    pub work_root: PathBuf,
    pub version: String,
    pub archive_path: Option<PathBuf>,
    pub backup_path: Option<PathBuf>,
    pub skip_backup_check: bool,
    pub allow_partial_backup: bool,
    /// Remove an existing `staged/xampp-{version}` directory and re-extract,
    /// instead of refusing. Operators previously had to delete it by hand.
    pub force: bool,
    /// The live install, when the caller knows it: the work folder must not
    /// overlap it, or staging would write a vendor tree into the install.
    pub production_root: Option<PathBuf>,
}

pub fn run_stage(opts: StageOptions) -> Result<StageReport> {
    if let Some(production) = &opts.production_root {
        crate::safety_io::separate(production, &opts.work_root)?;
    }
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        &opts.work_root,
        "stage a XAMPP build",
    )?;
    let release = by_version(&opts.work_root, &opts.version).ok_or_else(|| {
        MigrateError::Other(format!(
            "unsupported XAMPP version {}; run `release list` to see pinned versions, or `release pin {}` to pin a new one",
            opts.version, opts.version
        ))
    })?;
    validate_release(&release)?;
    let layout = WorkspaceLayout::new(opts.work_root.clone());
    layout.ensure_dirs().map_err(MigrateError::from)?;

    let stage_parent = layout.staged.join(format!("xampp-{}", release.version));
    // A finished stage is kept unless --force; an unfinished one (see
    // STAGE_MARKER) is just what a retry must replace.
    let replacing_unfinished = stage_parent.exists() && !opts.force && {
        stage_incomplete_reason(&stage_parent.join("xampp")).is_some()
    };
    if stage_parent.exists() && !opts.force && !replacing_unfinished {
        return Err(MigrateError::Other(format!(
            "staging directory already exists: {} (pass --force to remove and re-extract)",
            stage_parent.display()
        )));
    }
    // Any isolate backup for this version belongs to a tree that no longer
    // exists; isolate would otherwise restore it over the fresh extraction.
    let iso_backup = crate::isolate::isolation_backup_dir(&opts.work_root, &release.version);

    let mut warnings = Vec::new();
    if replacing_unfinished {
        warnings.push(
            "An unfinished staged tree (no completion marker) was found and replaced.".into(),
        );
    }
    let mut verify_summary = None;
    let backup_dir = if opts.skip_backup_check {
        None
    } else {
        let dir = crate::backup::explicit_or_latest_backup(
            opts.backup_path.clone(),
            &opts.work_root,
            crate::backup::LatestBackupPolicy::PointerOnly,
        )
        .map_err(|e| MigrateError::GateBlocked(e.to_string()))?
        .ok_or_else(|| {
            MigrateError::GateBlocked(
                "no backup folder found (latest-backup.json missing or stale); run backup first, \
                 pass --backup-path, or pass --skip-backup-check"
                    .into(),
            )
        })?;
        let report = verify_backup(&dir);
        verify_summary = Some(report.summary.clone());
        if !report.usable_for_full_upgrade(opts.allow_partial_backup) {
            return Err(MigrateError::GateBlocked(format!(
                "backup verification failed: {}",
                report.full_upgrade_refusal()
            )));
        }
        if report.summary.contains("PARTIAL") {
            warnings
                .push("Backup is partial; staging does not fix missing database exports.".into());
        }
        Some(dir)
    };

    let cold = layout.work_root.join("mysql-data-recovery").join("ibdata1");
    if !cold.is_file() {
        warnings.push(
            "Cold MariaDB snapshot (mysql-data-recovery/ibdata1) not detected. Staging is allowed, but \
             live cutover will block promote until you run the wizard Cold DB snapshot (SQL backups are \
             not a substitute for the datadir copy)."
                .into(),
        );
    }

    let user_supplied_archive = opts.archive_path.is_some();
    let archive = opts
        .archive_path
        .unwrap_or_else(|| layout.work_root.join(&release.zip_name));

    if !archive.is_file() {
        if user_supplied_archive {
            return Err(MigrateError::Other(format!(
                "archive not found: {}",
                archive.display()
            )));
        }
        crate::jobs::download_file(&release.download_url, &archive)?;
    }

    let archive_bytes = std::fs::metadata(&archive)?.len();
    let header = read_header(&archive, 8).map_err(|e| archive_locked_hint(&archive, e))?;
    if !is_zip_magic(&header) {
        return Err(MigrateError::Other(format!(
            "file is not a ZIP archive: {}",
            archive.display()
        )));
    }

    crate::jobs::report_progress("Verifying archive SHA256");
    let archive_sha256 = sha256_file(&archive).map_err(|e| archive_locked_hint(&archive, e))?;
    if !archive_sha256.eq_ignore_ascii_case(&release.expected_sha256) {
        return Err(MigrateError::Other(format!(
            "ZIP SHA256 mismatch. Expected {} but got {}. Do not extract. Delete {} and run this again to download a fresh copy; the same file is reused until you do.",
            release.expected_sha256,
            archive_sha256,
            archive.display()
        )));
    }

    replace_stage(
        &archive,
        &stage_parent,
        &iso_backup,
        &opts.work_root,
        &release.version,
        &archive_sha256,
        crate::disk::free_space,
    )?;

    let xampp_root = stage_parent.join("xampp");
    if !xampp_root.join("php").join("php.exe").is_file() {
        return Err(MigrateError::Other(format!(
            "unexpected ZIP layout under {}; php/php.exe missing",
            stage_parent.display()
        )));
    }

    let report = StageReport {
        created_at: Utc::now(),
        version: release.version.to_string(),
        archive_path: archive,
        archive_bytes,
        archive_sha256,
        stage_root: stage_parent,
        xampp_root,
        backup_dir,
        verify_summary,
        warnings,
    };

    write_stage_report(&layout, &report)?;
    Ok(report)
}

/// Free space kept beyond the archive's declared size: the work folder is
/// often on the live install's drive, and a full drive stops it too.
const STAGE_MARGIN: u64 = 512 << 20;

/// Replaces `stage_parent` (and the stale isolate backup) with a fresh
/// extraction of `archive`. Nothing usable is removed until the archive's
/// declared size plus a margin fits in what `free_space` reports as free;
/// space the old stage would free isn't counted, so a failed extraction
/// never costs a working stage.
fn replace_stage(
    archive: &Path,
    stage_parent: &Path,
    iso_backup: &Path,
    work_root: &Path,
    staged_version: &str,
    archive_sha256: &str,
    free_space: impl Fn(&Path) -> Option<u64>,
) -> Result<()> {
    for path in [stage_parent, iso_backup] {
        if !crate::safety_io::normalized(path)?
            .starts_with(crate::safety_io::normalized(work_root)?)
        {
            return Err(MigrateError::GateBlocked(
                "staging destination leaves work folder".into(),
            ));
        }
    }
    let (entries, declared) = zip_declared_totals(archive)?;
    check_stage_capacity(free_space(stage_parent), declared + STAGE_MARGIN)?;
    // A test instance left running against the staged tree we're about to
    // replace (e.g. a prior attempt that paused for manual testing and was
    // then abandoned/resumed rather than cleanly finished) holds files open
    // under it, which turned a plain remove_dir_all into an inexplicable,
    // un-actionable access-denied. Stop it first; both are no-ops if
    // nothing is tracked as running.
    crate::apache_smoke::stop_test_apache(work_root)?;
    crate::test_db::stop_test_database(work_root, staged_version)?;
    // Do not discard usable staged output until its replacement archive,
    // prerequisite backup and room to extract have all been verified.
    // Retried: a staging tree from an earlier attempt is exactly what
    // antivirus or an indexer scans right after it's written, and a bare
    // `remove_dir_all`/`create_dir_all` here previously failed instantly
    // with no detail and no retry, immediately after the archive SHA256
    // check (the "Download, verify, and extract" access-denied reports).
    for path in [stage_parent, iso_backup] {
        if path.exists() {
            crate::component_swap::remove_dir_all_with_retry(
                path,
                crate::component_swap::FILE_LOCK_TIMEOUT,
            )?;
        }
    }
    crate::component_swap::create_dir_all_with_retry(
        stage_parent,
        crate::component_swap::FILE_LOCK_TIMEOUT,
    )?;
    if let Err(e) = extract_zip(archive, stage_parent) {
        // This run created stage_parent (it was absent or removed above),
        // so a partial extraction is ours to clean up rather than leaving
        // it to block the next attempt.
        let _ = std::fs::remove_dir_all(stage_parent);
        return Err(e);
    }
    // Last, so only a complete extraction ever carries it.
    crate::safety_io::atomic_write(
        &stage_parent.join(STAGE_MARKER),
        &serde_json::to_vec_pretty(&StageMarker {
            version: staged_version.to_string(),
            archive_sha256: archive_sha256.to_string(),
            entries,
            completed_at: Utc::now(),
        })?,
    )?;
    Ok(())
}

fn check_stage_capacity(free: Option<u64>, needed: u64) -> Result<()> {
    let free = free.ok_or_else(|| {
        MigrateError::GateBlocked(
            "the work folder's free space can't be read, so extracting could fill its drive; nothing was removed or extracted"
                .into(),
        )
    })?;
    if free < needed {
        return Err(MigrateError::GateBlocked(format!(
            "not enough free space in the work folder to extract this build ({} MB needed, {} MB free); nothing was \
             removed or extracted. Free some space (or delete the old staged folder yourself), then stage again",
            needed >> 20,
            free >> 20
        )));
    }
    Ok(())
}

/// Entry count and total uncompressed size the archive declares, checked
/// against the safety ceilings.
fn zip_declared_totals(archive: &Path) -> Result<(usize, u64)> {
    let file =
        crate::component_swap::retry_io_value(crate::component_swap::FILE_LOCK_TIMEOUT, || {
            File::open(archive)
        })
        .map_err(|e| archive_locked_hint(archive, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| MigrateError::Other(e.to_string()))?;
    declared_totals(&mut zip)
}

fn declared_totals(zip: &mut zip::ZipArchive<File>) -> Result<(usize, u64)> {
    let mut total_uncompressed: u64 = 0;
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
    }
    check_zip_safety_limits(zip.len(), total_uncompressed)?;
    Ok((zip.len(), total_uncompressed))
}

pub(crate) fn read_header(path: &Path, len: usize) -> std::io::Result<Vec<u8>> {
    let mut file =
        crate::component_swap::retry_io_value(crate::component_swap::FILE_LOCK_TIMEOUT, || {
            File::open(path)
        })?;
    let mut buf = vec![0u8; len];
    let n = file.read(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

/// After the retry above gives up, name the usual holder instead of the bare
/// OS text: a freshly downloaded archive is exactly what antivirus scans.
/// Also logs attributes `File::open` never surfaces (readonly, reparse
/// point, cloud placeholder) so a repeat failure is diagnosable from the
/// session log alone, without reproducing it live.
pub(crate) fn archive_locked_hint(path: &Path, e: std::io::Error) -> MigrateError {
    let detail = format!(
        "path={} raw_os_error={:?} kind={:?} {} err={e}",
        path.display(),
        e.raw_os_error(),
        e.kind(),
        describe_file_attrs(path),
    );
    crate::diagnostics::record("archive_access_denied", "stage", &detail);
    if !crate::component_swap::is_lock_error(&e) {
        // Still surface the detail even when it isn't recognized as a lock
        // error: that's exactly the gap that previously hid what kind/raw_os_error
        // this failure actually was, with nothing but "err=<os text>" in the
        // visible job log to go on. The diagnostics event above has the same
        // detail, but it's a separate file an operator reporting a failure
        // easily won't think to attach.
        return MigrateError::Other(format!("could not access {} ({detail})", path.display()));
    }
    MigrateError::Other(format!(
        "could not access {} ({detail}). Antivirus or an indexer may still have the freshly \
         downloaded/extracted file open; wait a few seconds and resume",
        path.display()
    ))
}

/// Attributes readable without opening the file for data access, so they
/// are available even when the open itself is what's denied.
#[cfg(windows)]
fn describe_file_attrs(path: &Path) -> String {
    use std::os::windows::fs::MetadataExt;
    const READONLY: u32 = 0x1;
    const HIDDEN: u32 = 0x2;
    const REPARSE_POINT: u32 = 0x400;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x400000; // cloud (OneDrive) placeholder not yet hydrated
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            let attrs = meta.file_attributes();
            let mut flags = Vec::new();
            for (bit, name) in [
                (READONLY, "readonly"),
                (HIDDEN, "hidden"),
                (REPARSE_POINT, "reparse_point"),
                (OFFLINE, "offline"),
                (RECALL_ON_DATA_ACCESS, "cloud_placeholder"),
            ] {
                if attrs & bit != 0 {
                    flags.push(name);
                }
            }
            format!(
                "len={} attrs=0x{attrs:x}({})",
                meta.len(),
                if flags.is_empty() {
                    "none".to_string()
                } else {
                    flags.join(",")
                }
            )
        }
        Err(e) => format!("symlink_metadata_failed={e}"),
    }
}

#[cfg(not(windows))]
fn describe_file_attrs(_path: &Path) -> String {
    String::new()
}

/// Defense-in-depth ceiling against a pathological compression ratio (zip
/// bomb) — well above any real XAMPP build (a few hundred MB uncompressed),
/// so this only ever fires on an adversarial archive. The SHA256 pin in
/// `release.rs` is the primary guard against a tampered download; this
/// backstops it in case that pin is ever repointed at an untrusted file.
const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 8 * 1024 * 1024 * 1024; // 8 GiB
const MAX_ZIP_ENTRIES: usize = 100_000;

/// Checked against the archive's own declared metadata (entry count, total
/// uncompressed size) before any entry is extracted, so a failure here never
/// leaves a partially-extracted tree on disk.
fn check_zip_safety_limits(entry_count: usize, total_uncompressed: u64) -> Result<()> {
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(MigrateError::Other(format!(
            "ZIP has {entry_count} entries, exceeding the {MAX_ZIP_ENTRIES} entry safety limit; refusing to extract"
        )));
    }
    if total_uncompressed > MAX_TOTAL_UNCOMPRESSED_BYTES {
        return Err(MigrateError::Other(format!(
            "ZIP declares {total_uncompressed} bytes uncompressed, exceeding the {MAX_TOTAL_UNCOMPRESSED_BYTES} byte safety limit; refusing to extract (possible zip bomb)"
        )));
    }
    Ok(())
}

/// Why a ZIP entry name can't be written safely on Windows, if it can't.
/// Rejects the same names the phpMyAdmin archive check does: empty or dot
/// parts, a trailing dot or space, control characters, `\ : < > " | ? *`
/// (`:` would write an alternate data stream) and device names such as
/// `NUL` or `COM1`, with or without an extension. A trailing `/` marks a
/// folder and is ignored.
pub(crate) fn zip_entry_name_problem(name: &str) -> Option<&'static str> {
    for part in name.strip_suffix('/').unwrap_or(name).split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Some("an empty or relative path part");
        }
        if part.ends_with(['.', ' ']) {
            return Some("a name ending in a dot or space");
        }
        if part
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Some("a character Windows doesn't allow in a name");
        }
        let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        let numbered = stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered {
            return Some("a Windows device name");
        }
    }
    None
}

pub(crate) fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    let file =
        crate::component_swap::retry_io_value(crate::component_swap::FILE_LOCK_TIMEOUT, || {
            File::open(archive)
        })
        .map_err(|e| archive_locked_hint(archive, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| MigrateError::Other(e.to_string()))?;
    let (_, declared_total) = declared_totals(&mut zip)?;
    let mut written_total: u64 = 0;

    let count = zip.len();
    for i in 0..count {
        if i % 500 == 0 {
            crate::jobs::check_cancelled()?;
            crate::jobs::report_progress(&format!("Extracting {i} of {count} files"));
        }
        let mut entry = zip
            .by_index(i)
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        let raw_name = entry
            .name()
            .map_err(|e| MigrateError::Other(e.to_string()))?
            .into_owned();
        if let Some(problem) = zip_entry_name_problem(&raw_name) {
            return Err(MigrateError::Other(format!(
                "unsafe ZIP entry path: {raw_name} ({problem})"
            )));
        }
        let name = raw_name.replace('/', std::path::MAIN_SEPARATOR_STR);
        let rel = Path::new(&name);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(MigrateError::Other(format!(
                "unsafe ZIP entry path: {raw_name}"
            )));
        }
        let out = dest.join(rel);
        if !crate::safety_io::normalized(&out)?.starts_with(crate::safety_io::normalized(dest)?) {
            return Err(MigrateError::Other(format!(
                "unsafe ZIP entry path: {raw_name}"
            )));
        }
        if entry.is_dir() {
            crate::component_swap::create_dir_all_with_retry(
                &out,
                crate::component_swap::FILE_LOCK_TIMEOUT,
            )?;
        } else {
            if let Some(parent) = out.parent() {
                crate::component_swap::create_dir_all_with_retry(
                    parent,
                    crate::component_swap::FILE_LOCK_TIMEOUT,
                )?;
            }
            let mut outfile = crate::component_swap::retry_io_value(
                crate::component_swap::FILE_LOCK_TIMEOUT,
                || File::create(&out),
            )
            .map_err(|e| archive_locked_hint(&out, e))?;
            // The sizes in a ZIP are the file's own claim. Stop at one byte
            // past what this entry declared, and at the archive's declared
            // total, so a lying entry can't write more than was checked.
            let declared = entry.size();
            let written = copy(
                &mut (&mut entry).take(declared.saturating_add(1)),
                &mut outfile,
            )
            .map_err(MigrateError::from)?;
            written_total = written_total.saturating_add(written);
            if written > declared || written_total > declared_total {
                return Err(MigrateError::Other(format!(
                    "ZIP entry {raw_name} is larger than the archive declares; refusing to extract"
                )));
            }
        }
    }
    Ok(())
}

fn write_stage_report(layout: &WorkspaceLayout, report: &StageReport) -> std::io::Result<()> {
    let stamp = report.created_at.format("%Y%m%d-%H%M%S");
    let path = layout
        .reports
        .join(format!("Stage-{stamp}"))
        .join("stage-report.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::safety_io::atomic_write(&path, serde_json::to_string_pretty(report)?.as_bytes())?;
    Ok(())
}

/// Whether a ZIP entry is one the bundled-version check needs: the package's
/// `mysqld.exe`, or a DLL beside it (the runtime a clean machine may lack).
/// Returns the file name to write it under.
fn bundled_server_entry(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    let file = lower.strip_prefix("xampp/mysql/bin/")?;
    if file.is_empty() || file.contains('/') || zip_entry_name_problem(file).is_some() {
        return None;
    }
    (file == "mysqld.exe" || file.ends_with(".dll")).then(|| &name[name.len() - file.len()..])
}

/// The MariaDB version inside the XAMPP package, read before anything is
/// staged so a downgrade can stop the run before the backup. Verifies the
/// archive against its pinned SHA-256 (as staging does) before running
/// anything from it, then extracts only `mysql\bin\mysqld.exe` and its DLLs to
/// a temporary folder in the work folder, asks it for `--version`, and
/// removes the folder. `Err` says why the version couldn't be read (for
/// instance, the package isn't downloaded yet); it is never a pass.
pub fn bundled_mariadb_version(
    work_root: &Path,
    version: &str,
    archive_path: Option<&Path>,
) -> std::result::Result<crate::mariadb_update::MariaDbVersion, String> {
    const MAX_ENTRY: u64 = 256 * 1024 * 1024;
    let release = by_version(work_root, version)
        .ok_or_else(|| format!("XAMPP {version} isn't a pinned release"))?;
    validate_release(&release).map_err(|e| e.to_string())?;
    let archive = archive_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| work_root.join(&release.zip_name));
    if !archive.is_file() {
        return Err(format!(
            "the XAMPP package isn't downloaded yet ({} is downloaded during staging)",
            archive.display()
        ));
    }
    crate::jobs::report_progress("Checking the MariaDB version in the XAMPP package");
    let sha =
        sha256_file(&archive).map_err(|e| format!("{} can't be read ({e})", archive.display()))?;
    if !sha.eq_ignore_ascii_case(&release.expected_sha256) {
        return Err(format!(
            "{} doesn't match the pinned SHA-256, so nothing in it was run (staging will refuse it too)",
            archive.display()
        ));
    }
    let file = File::open(&archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let temp = work_root.join(format!(".bundled-mariadb-{:016x}", rand::random::<u64>()));
    let bin = temp.join("mysql").join("bin");
    let result = (|| {
        std::fs::create_dir_all(&bin).map_err(|e| e.to_string())?;
        let mut found = false;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            let raw = entry.name().map_err(|e| e.to_string())?.into_owned();
            let Some(file_name) = bundled_server_entry(&raw).map(str::to_owned) else {
                continue;
            };
            if entry.is_dir() || entry.size() > MAX_ENTRY {
                continue;
            }
            found |= file_name.eq_ignore_ascii_case("mysqld.exe");
            let mut out = File::create(bin.join(&file_name)).map_err(|e| e.to_string())?;
            let declared = entry.size();
            let written = copy(&mut (&mut entry).take(declared.saturating_add(1)), &mut out)
                .map_err(|e| e.to_string())?;
            if written > declared {
                return Err(format!("{raw} is larger than the archive declares"));
            }
        }
        if !found {
            return Err("the package has no mysql\\bin\\mysqld.exe".to_owned());
        }
        crate::mariadb_update::folder_version(&temp.join("mysql"))
            .ok_or_else(|| "the package's mysqld.exe didn't report a MariaDB version".to_owned())
    })();
    let _ = std::fs::remove_dir_all(&temp);
    result
}

pub fn staged_xampp_root(work_root: &Path, version: &str) -> PathBuf {
    WorkspaceLayout::new(work_root.to_path_buf())
        .staged
        .join(format!("xampp-{version}"))
        .join("xampp")
}

/// Bytes to reserve for one staged XAMPP tree in disk estimates.
pub fn estimated_staged_tree_bytes(
    work_root: &Path,
    version: &str,
    archive_path: Option<&Path>,
) -> u64 {
    const FALLBACK: u64 = 1024 * 1024 * 1024;
    let stage_parent = WorkspaceLayout::new(work_root.to_path_buf())
        .staged
        .join(format!("xampp-{version}"));
    if stage_parent.is_dir() {
        return crate::disk::dir_size(&stage_parent);
    }
    if let Some(archive) = archive_path.filter(|p| p.is_file()) {
        if let Ok(meta) = std::fs::metadata(archive) {
            return meta.len();
        }
    }
    if let Some(release) = by_version(work_root, version) {
        if let Some(bytes) = release.zip_size_bytes {
            return bytes;
        }
    }
    FALLBACK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_packages_server_and_its_dlls_are_taken_for_the_version_check() {
        assert_eq!(
            bundled_server_entry("xampp/mysql/bin/mysqld.exe"),
            Some("mysqld.exe")
        );
        assert_eq!(
            bundled_server_entry("xampp/mysql/bin/VCRUNTIME140.dll"),
            Some("VCRUNTIME140.dll")
        );
        for name in [
            "xampp/mysql/bin/mysql.exe",
            "xampp/mysql/bin/plugin/x.dll",
            "xampp/php/mysqld.exe",
            "other/mysql/bin/mysqld.exe",
            "xampp/mysql/bin/",
            "xampp/mysql/bin/nul.dll",
            "xampp/mysql/bin/a:b.dll",
        ] {
            assert_eq!(bundled_server_entry(name), None, "{name}");
        }
    }

    /// Reads the real MariaDB version out of a real XAMPP package, pinned to
    /// its own hash in a throwaway work folder. Reads the zip only.
    #[test]
    #[ignore = "requires XAMPP_TOOLBOX_TEST_XAMPP_ZIP (a real XAMPP .zip) and XAMPP_TOOLBOX_TEST_XAMPP_ZIP_MARIADB (its MariaDB version)"]
    fn the_bundled_mariadb_version_is_read_from_a_real_package() {
        let zip = PathBuf::from(std::env::var("XAMPP_TOOLBOX_TEST_XAMPP_ZIP").unwrap());
        let expected = std::env::var("XAMPP_TOOLBOX_TEST_XAMPP_ZIP_MARIADB").unwrap();
        let work =
            std::env::temp_dir().join(format!("xampp-bundled-real-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&work).unwrap();
        let release = crate::release::XamppRelease {
            version: "99.0.0".into(),
            zip_name: "xampp-windows-x64-99.0.0-0-VS16.zip".into(),
            download_url: "https://downloads.sourceforge.net/project/xampp/XAMPP%20Windows/99.0.0/xampp-windows-x64-99.0.0-0-VS16.zip".into(),
            expected_sha256: sha256_file(&zip).unwrap(),
            zip_size_bytes: None,
        };
        std::fs::write(
            crate::release::known_releases_path(&work),
            serde_json::to_vec(&[release]).unwrap(),
        )
        .unwrap();
        let started = std::time::Instant::now();
        let version = bundled_mariadb_version(&work, "99.0.0", Some(&zip)).unwrap();
        eprintln!("read {version} in {:?}", started.elapsed());
        assert_eq!(version.to_string(), expected);
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn rejects_damaged_xampp_pin_fields() {
        let mut r = by_version(Path::new("."), "8.2.12").unwrap();
        assert!(validate_release(&r).is_ok());
        r.zip_name = "C:/outside.zip".into();
        assert!(validate_release(&r).is_err());
        r = by_version(Path::new("."), "8.2.12").unwrap();
        r.download_url = "https://example.com/archive.zip".into();
        assert!(validate_release(&r).is_err());
        r = by_version(Path::new("."), "8.2.12").unwrap();
        r.expected_sha256 = "bad".into();
        assert!(validate_release(&r).is_err());
    }

    #[test]
    fn rejects_too_many_entries() {
        let err = check_zip_safety_limits(MAX_ZIP_ENTRIES + 1, 0).expect_err("should reject");
        assert!(err.to_string().contains("entries"), "{err}");
    }

    #[test]
    fn rejects_oversized_uncompressed_total() {
        let err = check_zip_safety_limits(1, MAX_TOTAL_UNCOMPRESSED_BYTES + 1)
            .expect_err("should reject");
        assert!(err.to_string().contains("uncompressed"), "{err}");
    }

    #[test]
    fn accepts_ordinary_archive_sizes() {
        // Roughly the shape of a real XAMPP 8.2.12 build: tens of thousands
        // of files, a few hundred MB uncompressed.
        assert!(check_zip_safety_limits(40_000, 600 * 1024 * 1024).is_ok());
    }

    #[test]
    fn a_build_that_wont_fit_never_costs_the_working_stage() {
        use std::io::Write;
        let work =
            std::env::temp_dir().join(format!("xampp-stage-space-{:016x}", rand::random::<u64>()));
        let stage_parent = work.join("staged").join("xampp-8.2.12");
        let iso_backup = work.join("isolate-backup");
        std::fs::create_dir_all(stage_parent.join("xampp/php")).unwrap();
        std::fs::write(stage_parent.join("xampp/php/php.exe"), b"old stage").unwrap();
        let archive = work.join("xampp.zip");
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        zip.start_file(
            "xampp/php/php.exe",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(&[b'n'; 4096]).unwrap();
        zip.finish().unwrap();
        let needed = 4096 + STAGE_MARGIN;

        for free in [None, Some(needed - 1)] {
            let refused = replace_stage(
                &archive,
                &stage_parent,
                &iso_backup,
                &work,
                "8.2.0",
                "abc",
                |_| free,
            )
            .unwrap_err()
            .to_string();
            assert!(refused.contains("nothing was removed"), "{refused}");
            assert_eq!(
                std::fs::read(stage_parent.join("xampp/php/php.exe")).unwrap(),
                b"old stage",
                "the usable stage is kept"
            );
        }

        replace_stage(
            &archive,
            &stage_parent,
            &iso_backup,
            &work,
            "8.2.0",
            "abc",
            |_| Some(needed),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(stage_parent.join("xampp/php/php.exe")).unwrap(),
            vec![b'n'; 4096]
        );
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn zip_entry_names_windows_cannot_hold_safely_are_named_and_ordinary_ones_pass() {
        for bad in [
            "xampp/a.txt:stream",
            "xampp/nul",
            "xampp/aux.txt",
            "xampp/COM1.log",
            "xampp/lpt9",
            "xampp/name.",
            "xampp/name ",
            "xampp//twice",
            "xampp/./x",
            "xampp/../x",
            "xampp/a\\b",
            "xampp/a*b",
            "xampp/a\u{1}b",
        ] {
            assert!(
                zip_entry_name_problem(bad).is_some(),
                "{bad} should be refused"
            );
        }
        for good in [
            "xampp/",
            "xampp/php/php.exe",
            "xampp/Program Files/x.dll",
            "xampp/.htaccess",
            "xampp/console.php",
            "xampp/COM10.txt",
            "xampp/mysql/share/charsets/Index.xml",
        ] {
            assert_eq!(zip_entry_name_problem(good), None, "{good} should pass");
        }
    }

    #[test]
    fn extraction_refuses_an_entry_that_would_write_a_data_stream_and_writes_nothing_else_after_it()
    {
        use std::io::Write;
        let work =
            std::env::temp_dir().join(format!("xampp-extract-name-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&work).unwrap();
        let archive = work.join("a.zip");
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("xampp/ok.txt", options).unwrap();
        zip.write_all(b"fine").unwrap();
        zip.start_file("xampp/ok.txt:hidden", options).unwrap();
        zip.write_all(b"stream").unwrap();
        zip.start_file("xampp/after.txt", options).unwrap();
        zip.write_all(b"never").unwrap();
        zip.finish().unwrap();
        let dest = work.join("out");
        std::fs::create_dir_all(&dest).unwrap();

        let err = extract_zip(&archive, &dest).unwrap_err().to_string();
        assert!(
            err.contains("unsafe ZIP entry path") && err.contains("ok.txt:hidden"),
            "{err}"
        );
        assert!(!dest.join("xampp").join("after.txt").exists());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn an_ordinary_archive_still_extracts_in_full() {
        use std::io::Write;
        let work =
            std::env::temp_dir().join(format!("xampp-extract-ok-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&work).unwrap();
        let archive = work.join("a.zip");
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.add_directory("xampp/php/", options).unwrap();
        zip.start_file("xampp/php/php.exe", options).unwrap();
        zip.write_all(&[b'x'; 10_000]).unwrap();
        zip.start_file("xampp/empty.txt", options).unwrap();
        zip.finish().unwrap();
        let dest = work.join("out");
        std::fs::create_dir_all(&dest).unwrap();

        extract_zip(&archive, &dest).unwrap();
        assert_eq!(
            std::fs::read(dest.join("xampp/php/php.exe")).unwrap().len(),
            10_000
        );
        assert!(dest.join("xampp/empty.txt").is_file());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn accepts_exactly_at_the_limits() {
        assert!(check_zip_safety_limits(MAX_ZIP_ENTRIES, MAX_TOTAL_UNCOMPRESSED_BYTES).is_ok());
    }

    /// A stage whose extraction a kill, reboot or antivirus ended part-way
    /// has `php/php.exe` (it comes early in the archive) but no marker.
    #[test]
    fn an_extraction_cut_short_is_never_taken_for_a_finished_stage() {
        use std::io::Write;
        let work =
            std::env::temp_dir().join(format!("xampp-stage-marker-{:016x}", rand::random::<u64>()));
        let stage_parent = work.join("staged").join("xampp-8.2.0");
        let stage_xampp = stage_parent.join("xampp");
        let iso_backup = work.join("isolate-backup");

        std::fs::create_dir_all(stage_xampp.join("php")).unwrap();
        std::fs::write(stage_xampp.join("php/php.exe"), b"half").unwrap();
        let reason = stage_incomplete_reason(&stage_xampp).unwrap();
        assert!(reason.contains("no completion marker"), "{reason}");
        assert!(!stage_is_complete(&stage_xampp));
        let refused = require_complete_stage(&stage_xampp)
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("isn't a finished stage") && refused.contains("Stage it again"),
            "{refused}"
        );

        let archive = work.join("xampp.zip");
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        for name in ["xampp/php/php.exe", "xampp/phpMyAdmin/index.php"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"fixture").unwrap();
        }
        zip.finish().unwrap();
        replace_stage(
            &archive,
            &stage_parent,
            &iso_backup,
            &work,
            "8.2.0",
            "deadbeef",
            |_| Some(u64::MAX),
        )
        .unwrap();
        assert!(stage_is_complete(&stage_xampp));
        let marker: StageMarker =
            serde_json::from_slice(&std::fs::read(stage_parent.join(STAGE_MARKER)).unwrap())
                .unwrap();
        assert_eq!(
            (marker.archive_sha256.as_str(), marker.entries),
            ("deadbeef", 2)
        );

        // The marker is what makes it finished: without it, or damaged, it isn't.
        std::fs::write(stage_parent.join(STAGE_MARKER), b"{ truncated").unwrap();
        assert!(stage_incomplete_reason(&stage_xampp)
            .unwrap()
            .contains("damaged"));
        std::fs::remove_file(stage_parent.join(STAGE_MARKER)).unwrap();
        assert!(!stage_is_complete(&stage_xampp));
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_work_folder_inside_the_install_is_refused_before_anything_is_written() {
        let base = std::env::temp_dir().join(format!(
            "xampp-stage-overlap-{:016x}",
            rand::random::<u64>()
        ));
        let production = base.join("xampp");
        let work = production.join("htdocs").join("work");
        std::fs::create_dir_all(&work).unwrap();
        let refused = run_stage(StageOptions {
            work_root: work.clone(),
            version: "8.2.12".into(),
            archive_path: None,
            backup_path: None,
            skip_backup_check: true,
            allow_partial_backup: false,
            force: false,
            production_root: Some(production.clone()),
        })
        .unwrap_err()
        .to_string();
        assert!(refused.contains("must not overlap"), "{refused}");
        assert!(
            !work.join("staged").exists(),
            "nothing was written into the install"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
