//! The XAMPP-root files that name Tomcat's service program, and so change
//! when a Tomcat update changes the line (`tomcat8.exe` -> `tomcat9.exe`):
//!
//! - `xampp-control.ini`: `[BinaryNames]` `Tomcat=` (what the Control Panel
//!   looks for);
//! - `catalina_service.bat`: XAMPP's service install script.
//!
//! Edits are byte-preserving: only the program name changes. The originals
//! are copied into the work folder and recorded in the journal before the
//! first edit, and a rollback puts them back byte for byte.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::component_power::ini;
use crate::error::{MigrateError, Result};

pub const CONTROL_INI: &str = "xampp-control.ini";
pub const SERVICE_SCRIPT: &str = "catalina_service.bat";

/// One file the switch will change, with the bytes before and after.
#[derive(Debug, Clone)]
pub struct RootEdit {
    pub name: &'static str,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
    /// For the report.
    pub what: String,
}

/// What the journal keeps about a changed file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RootFileBackup {
    pub name: String,
    pub backup: PathBuf,
    pub before_sha256: String,
    pub after_sha256: String,
}

pub fn exe_name(major: u32) -> String {
    format!("tomcat{major}.exe")
}

fn read_if_present(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// `bytes` with every whole-word, case-insensitive `from` replaced by `to`.
fn replace_program(bytes: &[u8], from: &str, to: &str) -> Vec<u8> {
    let re = regex::bytes::Regex::new(&format!(r"(?i)\b{}\b", regex::escape(from))).unwrap();
    re.replace_all(bytes, regex::bytes::NoExpand(to.as_bytes()))
        .into_owned()
}

/// The files to change for a move from Tomcat `old_major` to `new_major`.
/// Only files that exist and really contain the old name appear; nothing is
/// created.
pub fn plan(root: &Path, old_major: u32, new_major: u32) -> Result<Vec<RootEdit>> {
    let mut edits = Vec::new();
    if old_major == new_major {
        return Ok(edits);
    }
    let (old_exe, new_exe) = (exe_name(old_major), exe_name(new_major));

    let ini_path = root.join(CONTROL_INI);
    if let Some(before) = read_if_present(&ini_path)? {
        if let Some(value) = ini::get(&before, "BinaryNames", "Tomcat") {
            if value.eq_ignore_ascii_case(&old_exe) {
                if let Some(after) = ini::set(&before, "BinaryNames", "Tomcat", &new_exe) {
                    if after != before {
                        edits.push(RootEdit {
                            name: CONTROL_INI,
                            before,
                            after,
                            what: format!(
                                "{CONTROL_INI}: [BinaryNames] Tomcat={old_exe} -> Tomcat={new_exe}"
                            ),
                        });
                    }
                }
            }
        }
    }

    let script_path = root.join(SERVICE_SCRIPT);
    if let Some(before) = read_if_present(&script_path)? {
        let after = replace_program(&before, &old_exe, &new_exe);
        if after != before {
            edits.push(RootEdit {
                name: SERVICE_SCRIPT,
                before,
                after,
                what: format!("{SERVICE_SCRIPT}: {old_exe} -> {new_exe}"),
            });
        }
    }
    Ok(edits)
}

/// Copies each original into `dir` and returns the journal's records. The
/// backups are on disk (and verified) before this returns.
pub fn back_up(dir: &Path, edits: &[RootEdit]) -> Result<Vec<RootFileBackup>> {
    let mut out = Vec::new();
    for edit in edits {
        let backup = dir.join(edit.name);
        crate::safety_io::atomic_write(&backup, &edit.before)?;
        let before_sha256 = crate::hash::sha256_bytes(&edit.before);
        if crate::hash::sha256_file(&backup)? != before_sha256 {
            return Err(MigrateError::Other(format!(
                "the backup of {} didn't match the original; nothing was changed",
                edit.name
            )));
        }
        out.push(RootFileBackup {
            name: edit.name.to_owned(),
            backup,
            before_sha256,
            after_sha256: crate::hash::sha256_bytes(&edit.after),
        });
    }
    Ok(out)
}

/// Writes the edits. A file that no longer holds what the plan read refuses
/// the write (someone changed it in between).
pub fn apply(root: &Path, edits: &[RootEdit]) -> Result<Vec<String>> {
    let mut done = Vec::new();
    for edit in edits {
        let path = root.join(edit.name);
        let now = std::fs::read(&path)?;
        if now != edit.before {
            return Err(MigrateError::GateBlocked(format!(
                "{} changed while the update was running; it wasn't edited",
                edit.name
            )));
        }
        crate::safety_io::atomic_write(&path, &edit.after)?;
        done.push(edit.what.clone());
    }
    Ok(done)
}

/// What a restore would do to one file.
#[derive(Debug, PartialEq, Eq)]
pub enum RestoreAction {
    /// Already as before (or never edited).
    Nothing,
    /// Holds the edited bytes (or is gone): the backup goes back.
    Restore(Vec<u8>),
}

/// Works out, without writing, what putting `backup` back means. Refuses a
/// file that holds neither the original nor the edited bytes: the update
/// didn't write that, so a restore would overwrite someone's changes.
pub fn plan_restore(root: &Path, backup: &RootFileBackup) -> Result<RestoreAction> {
    let saved = std::fs::read(&backup.backup).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "the saved copy of {} ({}) can't be read ({e}); restore it from there by hand",
            backup.name,
            backup.backup.display()
        ))
    })?;
    if crate::hash::sha256_bytes(&saved) != backup.before_sha256 {
        return Err(MigrateError::GateBlocked(format!(
            "the saved copy of {} ({}) isn't the original any more; nothing was rolled back",
            backup.name,
            backup.backup.display()
        )));
    }
    match read_if_present(&root.join(&backup.name))? {
        None => Ok(RestoreAction::Restore(saved)),
        Some(now) => {
            let hash = crate::hash::sha256_bytes(&now);
            if hash == backup.before_sha256 {
                Ok(RestoreAction::Nothing)
            } else if hash == backup.after_sha256 {
                Ok(RestoreAction::Restore(saved))
            } else {
                Err(MigrateError::GateBlocked(format!(
                    "{} was changed after the update edited it, so rolling back would overwrite \
                     those changes; nothing was rolled back. Compare it with the saved original at \
                     {} and fix it by hand, then roll back again",
                    backup.name,
                    backup.backup.display()
                )))
            }
        }
    }
}

/// Puts every file back; all are checked before the first is written.
pub fn restore(root: &Path, backups: &[RootFileBackup]) -> Result<Vec<String>> {
    let mut plans = Vec::new();
    for b in backups {
        plans.push((b, plan_restore(root, b)?));
    }
    let mut restored = Vec::new();
    for (b, action) in plans {
        if let RestoreAction::Restore(bytes) = action {
            crate::safety_io::atomic_write(&root.join(&b.name), &bytes)?;
            restored.push(b.name.clone());
        }
    }
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "xampp-rootfiles-{tag}-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    const INI: &[u8] = b"[Common]\r\nEdition=\r\n\r\n[BinaryNames]\r\nApache=httpd.exe\r\nTomcat=tomcat8.exe\r\n\r\n[Other]\r\nTomcat=keep\r\n";

    #[test]
    fn only_the_program_name_changes_and_everything_else_is_kept() {
        let root = temp("plan");
        std::fs::write(root.join(CONTROL_INI), INI).unwrap();
        let script = b"rem x\r\nset EXECUTABLE=%CATALINA_HOME%\\bin\\Tomcat8.exe\r\nif exist \"%CATALINA_HOME%\\bin\\tomcat8.exe\" goto ok\r\nrem tomcat88.exe stays\r\n";
        std::fs::write(root.join(SERVICE_SCRIPT), script).unwrap();
        let edits = plan(&root, 8, 9).unwrap();
        assert_eq!(edits.len(), 2);
        let ini_after = String::from_utf8(edits[0].after.clone()).unwrap();
        assert!(ini_after.contains("[BinaryNames]\r\nApache=httpd.exe\r\nTomcat=tomcat9.exe\r\n"));
        assert!(ini_after.contains("[Other]\r\nTomcat=keep\r\n"));
        let script_after = String::from_utf8(edits[1].after.clone()).unwrap();
        assert!(script_after.contains("bin\\tomcat9.exe\r\n"));
        assert!(script_after.contains("bin\\tomcat9.exe\" goto ok"));
        assert!(
            script_after.contains("tomcat88.exe stays"),
            "whole word only"
        );
        // Same major: nothing to do; files that don't name the old program are left.
        assert!(plan(&root, 9, 9).unwrap().is_empty());
        assert!(plan(&root, 10, 11).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_files_are_not_created() {
        let root = temp("missing");
        assert!(plan(&root, 8, 9).unwrap().is_empty());
        assert!(!root.join(CONTROL_INI).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_is_byte_for_byte_and_refuses_files_changed_since() {
        let root = temp("restore");
        let work = temp("restore-work");
        std::fs::write(root.join(CONTROL_INI), INI).unwrap();
        let edits = plan(&root, 8, 9).unwrap();
        let backups = back_up(&work, &edits).unwrap();
        apply(&root, &edits).unwrap();
        assert_ne!(std::fs::read(root.join(CONTROL_INI)).unwrap(), INI);
        assert_eq!(restore(&root, &backups).unwrap(), vec![CONTROL_INI]);
        assert_eq!(std::fs::read(root.join(CONTROL_INI)).unwrap(), INI);
        // A second restore after the first is a no-op.
        assert!(restore(&root, &backups).unwrap().is_empty());
        // Edited by someone after the update wrote it: refused, untouched.
        apply(&root, &edits).unwrap();
        std::fs::write(root.join(CONTROL_INI), b"someone else").unwrap();
        let refused = restore(&root, &backups).unwrap_err().to_string();
        assert!(
            refused.contains("was changed after the update edited it"),
            "{refused}"
        );
        assert_eq!(
            std::fs::read(root.join(CONTROL_INI)).unwrap(),
            b"someone else"
        );
        // apply refuses a file that changed since the plan.
        assert!(apply(&root, &edits).is_err());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&work);
    }
}
