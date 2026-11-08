//! Acquire missing PHP extension DLLs (windows.php.net or a compatible old tree)
//! and sync runtime DLL dependencies before enabling extensions in php.ini.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::apache_php_preload;
use crate::component_version::ComponentVersion as PhpVersion;
use crate::error::{MigrateError, Result};
use crate::php_update::extensions::{
    apply_extensions, extension_key, php_root_version, versions_allow_old_ext_copy,
    ExtensionApplyReport,
};
use crate::php_update::prepare::{enabled_extensions, extension_file_name, file_version, shared_dlls};
use crate::php_update::release::{self, download_and_extract, extracted_dir, find_pinned};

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

fn copy_file_recorded(src: &Path, dst: &Path, source: &str) -> Result<CopiedArtifact> {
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
            copied.push(copy_file_recorded(&src, &dst, source_label)?);
        }
    }
    Ok(copied)
}

fn acquire_extension_dll(
    dll: &str,
    old_php: &Path,
    new_php: &Path,
    official: Option<&Path>,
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
        return copy_file_recorded(&ext_dll_path(old_php, dll), &dst, "old_php");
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
    copy_file_recorded(&src, &dst, "windows_php_net")
}

pub fn repair_extensions(opts: ExtensionRepairOptions<'_>) -> Result<ExtensionRepairReport> {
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
        let (tree, w) = ensure_official_php_tree(
            opts.work_root,
            &new_ver,
            opts.allow_line_download,
        )?;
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
                .zip(Some(new_ver.clone()))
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
    })
}

