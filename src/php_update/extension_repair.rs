//! Acquire missing PHP extension DLLs (windows.php.net or a compatible old tree)
//! and sync runtime DLL dependencies before enabling extensions in php.ini.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::apache_php_preload;
use crate::component_version::ComponentVersion as PhpVersion;
use crate::error::{MigrateError, Result};
use crate::php_update::extensions::{
    apply_extensions, extension_key, php_root_version, php_startup_problems,
    versions_allow_old_ext_copy, ExtensionApplyReport,
};
use crate::php_update::prepare::{
    enabled_extensions, extension_file_name, file_version, shared_dlls,
};
use crate::php_update::release::{self, download_and_extract, extracted_dir, find_pinned};
use crate::php_update::switch::SwitchStep;
use crate::production_backup::ProductionBackup;

#[derive(Debug, Clone, Serialize)]
pub struct CopiedArtifact {
    pub name: String,
    /// `old_php`, `windows_php_net`
    pub source: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RepairSkip {
    pub ini_value: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtensionRepairReport {
    pub copied_extensions: Vec<CopiedArtifact>,
    pub copied_runtime_dlls: Vec<CopiedArtifact>,
    pub enabled: Vec<String>,
    pub skipped: Vec<RepairSkip>,
    pub preloads: Vec<String>,
    pub warnings: Vec<String>,
    /// Where the previous `php.ini` and `httpd-xampp.conf` were saved first.
    pub backup_dir: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ExtensionRepairOptions<'a> {
    pub xampp_root: &'a Path,
    pub new_php: &'a Path,
    pub old_php: &'a Path,
    pub work_root: &'a Path,
    pub selections: &'a [String],
    pub allow_line_download: bool,
}

fn ext_dll_path(php_root: &Path, dll: &str) -> PathBuf {
    php_root.join("ext").join(dll)
}

fn ext_has(php_root: &Path, dll: &str) -> bool {
    ext_dll_path(php_root, dll).is_file()
}

/// What a repair put into the live PHP folder, so a failed repair can take
/// it out again: files it created, and copies of the ones it replaced.
struct UndoLog {
    dir: PathBuf,
    created: Vec<PathBuf>,
    replaced: Vec<(PathBuf, PathBuf)>,
}

impl UndoLog {
    fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            created: Vec::new(),
            replaced: Vec::new(),
        }
    }

    /// Call before writing `dst`: notes that it is new, or saves what is there.
    fn before_write(&mut self, dst: &Path) -> Result<()> {
        if dst.is_file() {
            let saved = self
                .dir
                .join(format!("replaced-{:04}", self.replaced.len()));
            std::fs::copy(dst, &saved).map_err(|e| {
                MigrateError::Other(format!(
                    "couldn't save {} before replacing it: {e}",
                    dst.display()
                ))
            })?;
            self.replaced.push((dst.to_path_buf(), saved));
        } else {
            self.created.push(dst.to_path_buf());
        }
        Ok(())
    }

    /// Puts back every replaced file and removes every created one; what
    /// couldn't be undone is returned.
    fn undo(&self) -> Vec<String> {
        let mut left = Vec::new();
        for path in &self.created {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    left.push(format!("{}: {e}", path.display()))
                }
                _ => {}
            }
        }
        for (path, saved) in &self.replaced {
            if let Err(e) = std::fs::copy(saved, path) {
                left.push(format!("{}: {e}", path.display()));
            }
        }
        left
    }
}

fn copy_file_recorded(
    src: &Path,
    dst: &Path,
    source: &str,
    undo: &mut UndoLog,
) -> Result<CopiedArtifact> {
    undo.before_write(dst)?;
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            MigrateError::Other(format!("couldn't create {}: {e}", parent.display()))
        })?;
    }
    std::fs::copy(src, dst).map_err(|e| {
        MigrateError::Other(format!(
            "couldn't copy {} → {}: {e}",
            src.display(),
            dst.display()
        ))
    })?;
    Ok(CopiedArtifact {
        name: dst
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        source: source.into(),
        path: dst.display().to_string(),
    })
}

fn ensure_official_php_tree(
    work_root: &Path,
    new_ver: &PhpVersion,
    allow_line_download: bool,
) -> Result<(PathBuf, Vec<String>)> {
    let mut warnings = Vec::new();
    let exact = new_ver.to_string();
    if let Some(pin) = find_pinned(work_root, &exact) {
        let dir = extracted_dir(work_root, &pin);
        if dir.join("php.exe").is_file() {
            return Ok((dir, warnings));
        }
        return Ok((download_and_extract(work_root, &pin)?, warnings));
    }
    match release::fetch_verified_release(work_root, &exact) {
        Ok(rel) => {
            let dir = extracted_dir(work_root, &rel);
            if dir.join("php.exe").is_file() {
                return Ok((dir, warnings));
            }
            return Ok((download_and_extract(work_root, &rel)?, warnings));
        }
        Err(e) if allow_line_download => {
            warnings.push(format!(
                "exact PHP {exact} isn't published with a SHA-256 on windows.php.net ({e}); \
                 trying the current {} build instead",
                new_ver.line()
            ));
        }
        Err(e) => return Err(e),
    }
    let rel = release::fetch_verified_release(work_root, &new_ver.line())?;
    if let Some(got) = rel.php_version() {
        if !new_ver.same_release(&got) {
            warnings.push(format!(
                "downloaded PHP {got} for extensions; your install reports {new_ver}"
            ));
        }
    }
    let dir = extracted_dir(work_root, &rel);
    if dir.join("php.exe").is_file() {
        Ok((dir, warnings))
    } else {
        Ok((download_and_extract(work_root, &rel)?, warnings))
    }
}

fn sync_runtime_dlls(
    apache_bin: &Path,
    source_php: &Path,
    target_php: &Path,
    extension_files: &[String],
    source_label: &str,
    undo: &mut UndoLog,
) -> Result<Vec<CopiedArtifact>> {
    let shared = shared_dlls(apache_bin, target_php, extension_files);
    let mut copied = Vec::new();
    for entry in shared.iter().filter(|d| d.needed) {
        let src = source_php.join(&entry.name);
        if !src.is_file() {
            continue;
        }
        let dst = target_php.join(&entry.name);
        let should_copy = !dst.is_file()
            || matches!(
                (file_version(&src), file_version(&dst)),
                (Some(s), Some(d)) if s > d
            );
        if should_copy {
            copied.push(copy_file_recorded(&src, &dst, source_label, undo)?);
        }
    }
    Ok(copied)
}

fn acquire_extension_dll(
    dll: &str,
    old_php: &Path,
    new_php: &Path,
    official: Option<&Path>,
    undo: &mut UndoLog,
) -> Result<CopiedArtifact> {
    let dst = ext_dll_path(new_php, dll);
    if dst.is_file() {
        return Ok(CopiedArtifact {
            name: dll.into(),
            source: "already_present".into(),
            path: dst.display().to_string(),
        });
    }
    let old_ver = php_root_version(old_php);
    let new_ver = php_root_version(new_php);
    if ext_has(old_php, dll) {
        if let (Some(o), Some(n)) = (&old_ver, &new_ver) {
            if !versions_allow_old_ext_copy(o, n) {
                return Err(MigrateError::GateBlocked(format!(
                    "refusing to copy {dll} from PHP {o} into PHP {n}"
                )));
            }
        }
        return copy_file_recorded(&ext_dll_path(old_php, dll), &dst, "old_php", undo);
    }
    let official = official.ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "{dll} isn't in the old or new ext folders and no official PHP tree is available"
        ))
    })?;
    let src = ext_dll_path(official, dll);
    if !src.is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "official PHP build has no {dll} under ext"
        )));
    }
    copy_file_recorded(&src, &dst, "windows_php_net", undo)
}

/// The PHP update's journal allows extension changes only when there is no
/// update in progress or the last one finished (`Switched`, awaiting
/// finalize) or was rolled back; any step in between needs recovery first.
fn require_repairable_php_state(step: Option<SwitchStep>) -> Result<()> {
    match step {
        None | Some(SwitchStep::Switched) | Some(SwitchStep::RolledBack) => Ok(()),
        Some(step) => Err(MigrateError::GateBlocked(format!(
            "the PHP update is at step {step:?}; roll it back or recover it before changing extensions"
        ))),
    }
}

/// Everything the live-install entry points check before writing: nothing
/// else owns the install or the work folder, no other update is open, the
/// PHP update is in a state that allows it, and the folder is the install's
/// own `php`.
pub(crate) fn guard_live_php(
    xampp_root: &Path,
    work_root: &Path,
    php_root: &Path,
) -> Result<(
    crate::safety_io::OperationGuard,
    crate::safety_io::OperationGuard,
)> {
    let root_lock = crate::safety_io::operation_lock(xampp_root)?;
    let work_lock = crate::safety_io::operation_lock(work_root)?;
    crate::component_swap::ensure_no_other_update(
        work_root,
        crate::component_swap::Component::Php,
    )?;
    // A full-upgrade rollback would silently undo these edits to php.ini,
    // the extension DLLs and httpd-xampp.conf (pass 30 L5).
    crate::component_swap::ensure_no_full_upgrade_open_for(work_root, "changing PHP extensions")?;
    require_repairable_php_state(
        crate::php_update::switch::load_journal(work_root)?.map(|j| j.step),
    )?;
    let live = xampp_root.join("php");
    if crate::safety_io::normalized(php_root)? != crate::safety_io::normalized(&live)? {
        return Err(MigrateError::GateBlocked(format!(
            "extensions can only be changed in this install's own PHP folder ({}), not {}",
            live.display(),
            php_root.display()
        )));
    }
    Ok((root_lock, work_lock))
}

/// The result of a live change, before it is reported as done: Apache's
/// configuration still passes `httpd -t`, and PHP starts without messages.
fn verify_live_php(xampp_root: &Path, php_root: &Path) -> Result<()> {
    let httpd = xampp_root.join("apache").join("bin").join("httpd.exe");
    crate::php_update::test_instance::config_test(&httpd, xampp_root, None)?;
    let problems = php_startup_problems(php_root)?;
    if !problems.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "PHP reports problems at startup with the changed php.ini: {}",
            problems.join(" | ")
        )));
    }
    Ok(())
}

/// Puts `backup` and `undo` back after a failed live change and words the
/// error: what failed, and whether the previous state is back.
fn failed_live_change(
    error: MigrateError,
    backup: &ProductionBackup,
    undo: Option<&UndoLog>,
) -> MigrateError {
    let mut left = undo.map(UndoLog::undo).unwrap_or_default();
    if let Err(e) = backup.restore() {
        left.push(e.to_string());
    }
    crate::diagnostics::record(
        "extension_change_failed",
        "php_extensions",
        &error.to_string(),
    );
    if left.is_empty() {
        MigrateError::GateBlocked(format!(
            "{error}; the previous php.ini, httpd-xampp.conf and extension files were put back. \
             Apache was not restarted by this change"
        ))
    } else {
        MigrateError::GateBlocked(format!(
            "{error}; some changes couldn't be put back: {}. The saved copies are in {}",
            left.join("; "),
            backup.directory().display()
        ))
    }
}

/// Enables extensions in the live `php.ini` (a typed-folder action in the
/// app): serialized with every other change, saved first, verified with
/// `httpd -t` and PHP's own startup, and put back if either fails.
pub fn apply_extensions_to_install(
    xampp_root: &Path,
    work_root: &Path,
    selections: &[String],
) -> Result<ExtensionApplyReport> {
    let php_root = xampp_root.join("php");
    let _guards = guard_live_php(xampp_root, work_root, &php_root)?;
    let ini = php_root.join("php.ini");
    let backup = ProductionBackup::take(work_root, "php-extensions", &[ini.as_path()])?;
    let result = apply_extensions(&ini, selections).and_then(|report| {
        if !report.enabled.is_empty() {
            verify_live_php(xampp_root, &php_root)?;
        }
        Ok(report)
    });
    result.map_err(|e| failed_live_change(e, &backup, None))
}

/// Copies missing extension and runtime DLLs into the live PHP folder,
/// enables the selections and refreshes Apache's `LoadFile` preloads. The
/// two config files are saved first, every file written is recorded, and the
/// result is verified; a failure puts all of it back.
pub fn repair_extensions(opts: ExtensionRepairOptions<'_>) -> Result<ExtensionRepairReport> {
    let _guards = guard_live_php(opts.xampp_root, opts.work_root, opts.new_php)?;
    let ini = opts.new_php.join("php.ini");
    let conf = opts.xampp_root.join("apache/conf/extra/httpd-xampp.conf");
    let backup = ProductionBackup::take(
        opts.work_root,
        "php-extensions",
        &[ini.as_path(), conf.as_path()],
    )?;
    let mut undo = UndoLog::new(backup.directory());
    crate::diagnostics::record(
        "extension_repair_started",
        "php_extensions",
        &format!("saved copies in {}", backup.directory().display()),
    );
    let outcome = repair_extensions_unchecked(&opts, &mut undo).and_then(|report| {
        verify_live_php(opts.xampp_root, opts.new_php)?;
        Ok(report)
    });
    match outcome {
        Ok(mut report) => {
            report.backup_dir = Some(backup.directory().display().to_string());
            Ok(report)
        }
        Err(e) => Err(failed_live_change(e, &backup, Some(&undo))),
    }
}

fn repair_extensions_unchecked(
    opts: &ExtensionRepairOptions<'_>,
    undo: &mut UndoLog,
) -> Result<ExtensionRepairReport> {
    let apache_bin = opts.xampp_root.join("apache/bin");
    let ini = opts.new_php.join("php.ini");
    if !ini.is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "no php.ini under {}",
            opts.new_php.display()
        )));
    }
    let new_ver = php_root_version(opts.new_php).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "couldn't read PHP version in {}",
            opts.new_php.join("php.exe").display()
        ))
    })?;

    let needs_official = opts.selections.iter().any(|sel| {
        let dll = extension_file_name(sel);
        if ext_has(opts.new_php, &dll) {
            return false;
        }
        if ext_has(opts.old_php, &dll) {
            return php_root_version(opts.old_php)
                .zip(php_root_version(opts.new_php))
                .is_none_or(|(o, n)| !versions_allow_old_ext_copy(&o, &n));
        }
        true
    });

    let mut warnings = Vec::new();
    let official_tree = if needs_official {
        let (tree, w) =
            ensure_official_php_tree(opts.work_root, &new_ver, opts.allow_line_download)?;
        warnings.extend(w);
        Some(tree)
    } else {
        None
    };

    let mut copied_extensions = Vec::new();
    let mut skipped = Vec::new();
    let mut to_enable = Vec::new();

    let ini_text = std::fs::read_to_string(&ini)?;
    let already: std::collections::BTreeSet<String> = enabled_extensions(&ini_text)
        .iter()
        .map(|v| extension_key(v))
        .collect();

    for sel in opts.selections {
        let key = extension_key(sel);
        if already.contains(&key) && ext_has(opts.new_php, &extension_file_name(sel)) {
            skipped.push(RepairSkip {
                ini_value: sel.clone(),
                reason: "already enabled".into(),
            });
            continue;
        }
        let dll = extension_file_name(sel);
        if !ext_has(opts.new_php, &dll) {
            match acquire_extension_dll(
                &dll,
                opts.old_php,
                opts.new_php,
                official_tree.as_deref(),
                undo,
            ) {
                Ok(art) if art.source != "already_present" => copied_extensions.push(art),
                Ok(_) => {}
                Err(e) => {
                    skipped.push(RepairSkip {
                        ini_value: sel.clone(),
                        reason: e.to_string(),
                    });
                    continue;
                }
            }
        }
        to_enable.push(sel.clone());
    }

    let mut extension_files: Vec<String> = enabled_extensions(&ini_text)
        .iter()
        .map(|e| extension_file_name(e))
        .chain(to_enable.iter().map(|s| extension_file_name(s)))
        .collect();
    extension_files.sort();
    extension_files.dedup();

    let runtime_source = official_tree
        .as_deref()
        .or_else(|| {
            if php_root_version(opts.old_php)
                .zip(Some(new_ver))
                .is_some_and(|(o, n)| versions_allow_old_ext_copy(&o, &n))
            {
                Some(opts.old_php)
            } else {
                None
            }
        })
        .unwrap_or(opts.new_php);
    let runtime_label = if official_tree.is_some() {
        "windows_php_net"
    } else if runtime_source == opts.old_php {
        "old_php"
    } else {
        "skipped"
    };
    let copied_runtime_dlls = if runtime_label == "skipped" {
        Vec::new()
    } else {
        sync_runtime_dlls(
            &apache_bin,
            runtime_source,
            opts.new_php,
            &extension_files,
            runtime_label,
            undo,
        )?
    };

    let apply: ExtensionApplyReport = apply_extensions(&ini, &to_enable)?;
    let preloads = apache_php_preload::apply(opts.xampp_root)?;

    Ok(ExtensionRepairReport {
        copied_extensions,
        copied_runtime_dlls,
        enabled: apply.enabled,
        skipped,
        preloads,
        warnings,
        backup_dir: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_change_only_when_the_php_update_is_finished_or_absent() {
        require_repairable_php_state(None).unwrap();
        require_repairable_php_state(Some(SwitchStep::Switched)).unwrap();
        require_repairable_php_state(Some(SwitchStep::RolledBack)).unwrap();
        for step in [
            SwitchStep::Started,
            SwitchStep::ApacheStopped,
            SwitchStep::OldMovedAside,
            SwitchStep::NewInPlace,
            SwitchStep::ConfigEdited,
            SwitchStep::ApacheStarted,
        ] {
            let refused = require_repairable_php_state(Some(step))
                .unwrap_err()
                .to_string();
            assert!(refused.contains("roll it back or recover"), "{refused}");
        }
    }

    #[test]
    fn a_failed_repair_removes_what_it_created_and_restores_what_it_replaced() {
        let base =
            std::env::temp_dir().join(format!("xampp-ext-undo-{:016x}", rand::random::<u64>()));
        let saved = base.join("saved");
        std::fs::create_dir_all(&saved).unwrap();
        let created = base.join("php_new.dll");
        let replaced = base.join("vcruntime.dll");
        std::fs::write(&replaced, "old runtime").unwrap();
        let mut undo = UndoLog::new(&saved);
        let src = base.join("src.dll");
        std::fs::write(&src, "new bytes").unwrap();
        copy_file_recorded(&src, &created, "old_php", &mut undo).unwrap();
        copy_file_recorded(&src, &replaced, "old_php", &mut undo).unwrap();
        assert_eq!(std::fs::read_to_string(&replaced).unwrap(), "new bytes");
        assert!(undo.undo().is_empty());
        assert!(!created.exists(), "a file the repair created is removed");
        assert_eq!(std::fs::read_to_string(&replaced).unwrap(), "old runtime");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn live_changes_refuse_a_folder_that_is_not_the_installs_own_php() {
        let base =
            std::env::temp_dir().join(format!("xampp-ext-live-{:016x}", rand::random::<u64>()));
        let root = base.join("xampp");
        let work = base.join("work");
        for dir in ["php", "apache/bin", "apache/conf/extra", "mysql", "htdocs"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::create_dir_all(base.join("elsewhere")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let error = guard_live_php(&root, &work, &base.join("elsewhere"))
            .expect_err("another folder is refused")
            .to_string();
        assert!(error.contains("this install's own PHP folder"), "{error}");
        guard_live_php(&root, &work, &root.join("php")).unwrap();
        // An unrelated open component update blocks it too.
        std::fs::write(
            work.join("mariadb-update-journal.json"),
            br#"{"step":"switched"}"#,
        )
        .unwrap();
        let error = guard_live_php(&root, &work, &root.join("php"))
            .expect_err("an open MariaDB update blocks it")
            .to_string();
        assert!(error.contains("still open"), "{error}");
        std::fs::remove_dir_all(base).unwrap();
    }
}
