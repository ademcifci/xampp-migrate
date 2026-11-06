use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XamppRelease {
    pub version: String,
    pub zip_name: String,
    pub download_url: String,
    pub expected_sha256: String,
    /// Compressed ZIP size from SourceForge when pinned; used for disk estimates.
    #[serde(default)]
    pub zip_size_bytes: Option<u64>,
}

const KNOWN_RELEASES_FILENAME: &str = "known-releases.json";

/// `expected_sha256` was originally recorded by hand, since apachefriends.org
/// only publishes MD5/SHA1 for this build. Independently verified by
/// downloading `download_url` fresh and computing its sha256 on 2026-10-13 —
/// it matched exactly. `stage` still fails safe on any future mismatch
/// regardless (e.g. if the vendor ever replaces the file at this URL).
///
/// This is the only release trusted out of the box. Any other version must
/// go through `release pin`, which downloads it, computes its SHA256 itself,
/// cross-checks that against the MD5 SourceForge's file feed publishes for
/// the same file, and only then records it into `known-releases.json` next
/// to it — the same manual process this entry went through, made repeatable.
fn builtin_releases() -> Vec<XamppRelease> {
    vec![XamppRelease {
        version: "8.2.12".to_string(),
        zip_name: "xampp-windows-x64-8.2.12-0-VS16.zip".to_string(),
        download_url:
            "https://downloads.sourceforge.net/project/xampp/XAMPP%20Windows/8.2.12/xampp-windows-x64-8.2.12-0-VS16.zip"
                .to_string(),
        expected_sha256: "5F925BDB474D1DAEC61461CE76649B2464E446F95342254248369A3043066108".to_string(),
        zip_size_bytes: None,
    }]
}

pub fn known_releases_path(work_root: &Path) -> PathBuf {
    work_root.join(KNOWN_RELEASES_FILENAME)
}

/// Built-in releases merged with any locally pinned ones (pinned entries
/// take precedence by version, in case a pin is ever re-run to update one).
/// Only what the user has actually pinned via `release pin` — never
/// includes the builtin seed. Keeping this separate from
/// `load_known_releases` means `pin_release` can rewrite the file with
/// just the user's own pins, so a future correction to a builtin entry
/// (e.g. the 8.2.12 seed) isn't silently shadowed by a stale copy of the
/// old builtin value that got frozen into this file by an unrelated pin.
fn load_pinned_only(work_root: &Path) -> Vec<XamppRelease> {
    checked_pinned(work_root).unwrap_or_default()
}

/// The pins; empty only when there is no file. A file that can't be read or
/// parsed is an error, so writing a pin never replaces the operator's others.
fn checked_pinned(work_root: &Path) -> Result<Vec<XamppRelease>> {
    let path = known_releases_path(work_root);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(MigrateError::GateBlocked(format!(
                "{} can't be read ({e}); it was left as it is",
                path.display()
            )))
        }
    };
    serde_json::from_str::<Vec<XamppRelease>>(&text).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "{} is damaged ({e}); fix it or move it aside before pinning another release. It was left as it is",
            path.display()
        ))
    })
}

pub fn load_known_releases(work_root: &Path) -> Vec<XamppRelease> {
    let mut releases = builtin_releases();
    for p in load_pinned_only(work_root) {
        match releases.iter_mut().find(|r| r.version == p.version) {
            Some(existing) => *existing = p,
            None => releases.push(p),
        }
    }
    releases.sort_by_key(|r| version_key(&r.version));
    releases
}

pub fn by_version(work_root: &Path, version: &str) -> Option<XamppRelease> {
    load_known_releases(work_root)
        .into_iter()
        .find(|r| r.version == version)
}

/// Highest known (built-in or pinned) XAMPP version for this work root.
pub fn suggest_staged_version(work_root: &Path) -> String {
    load_known_releases(work_root)
        .into_iter()
        .max_by_key(|r| version_key(&r.version))
        .map(|r| r.version)
        .unwrap_or_else(|| "8.2.12".to_string())
}

/// Writes (or updates) one pinned release into `known-releases.json` under
/// `work_root`. Only `release pin` should call this, after it has already
/// downloaded the file and verified its hash — this function itself does no
/// verification, it only persists what the caller already checked.
pub fn pin_release(work_root: &Path, release: XamppRelease) -> Result<()> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work_root,
        "record a pinned release",
    )?;
    let mut releases = checked_pinned(work_root)?;
    releases.retain(|r| r.version != release.version);
    releases.push(release);
    releases.sort_by_key(|r| version_key(&r.version));
    let json = serde_json::to_string_pretty(&releases)?;
    crate::safety_io::atomic_write(&known_releases_path(work_root), json.as_bytes())?;
    Ok(())
}

/// Parses a dotted version string into comparable numeric segments so
/// "8.2.4" < "8.2.12" (plain string/lexicographic compare would get this
/// backwards). Non-numeric segments sort as 0, which only matters for
/// malformed input that should never reach here.
pub fn version_key(version: &str) -> Vec<u32> {
    version
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0))
        .collect()
}

/// ZIP local file header magic: PK\x03\x04, PK\x05\x06 (empty), PK\x07\x08 (spanned).
pub fn is_zip_magic(header: &[u8]) -> bool {
    if header.len() < 4 {
        return false;
    }
    header[0] == 0x50 && header[1] == 0x4B && matches!(header[2], 0x03 | 0x05 | 0x07)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn zip_magic() {
        assert!(is_zip_magic(&[0x50, 0x4B, 0x03, 0x04]));
        assert!(!is_zip_magic(&[0x00, 0x00, 0x00, 0x00]));
    }

    #[test]
    fn version_key_orders_numerically_not_lexicographically() {
        assert!(version_key("8.2.4") < version_key("8.2.12"));
        assert!(version_key("8.1.25") < version_key("8.2.0"));
    }

    #[test]
    fn a_damaged_pin_file_is_never_replaced_by_a_new_pin() {
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-test-{}", rand_suffix()));
        fs::create_dir_all(&dir).unwrap();
        let damaged = b"[{\"version\": \"8.2.4\", \"zip_name\":";
        fs::write(known_releases_path(&dir), damaged).unwrap();
        let pin = XamppRelease {
            version: "8.3.1".to_string(),
            zip_name: "xampp-windows-x64-8.3.1-0-VS16.zip".to_string(),
            download_url: "https://example.invalid/xampp-windows-x64-8.3.1-0-VS16.zip".to_string(),
            expected_sha256: "a".repeat(64),
            zip_size_bytes: None,
        };
        let refused = pin_release(&dir, pin).unwrap_err().to_string();
        assert!(refused.contains("damaged"), "{refused}");
        assert_eq!(fs::read(known_releases_path(&dir)).unwrap(), damaged);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn builtin_release_resolves_without_any_pinned_file() {
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-test-{}", rand_suffix()));
        let release = by_version(&dir, "8.2.12").expect("builtin release");
        assert_eq!(release.zip_name, "xampp-windows-x64-8.2.12-0-VS16.zip");
    }

    #[test]
    fn suggest_staged_version_uses_highest_known_release() {
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-test-{}", rand_suffix()));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(suggest_staged_version(&dir), "8.2.12");
        pin_release(
            &dir,
            XamppRelease {
                version: "8.3.1".to_string(),
                zip_name: "xampp-windows-x64-8.3.1-0-VS16.zip".to_string(),
                download_url: "https://example.invalid/xampp-windows-x64-8.3.1-0-VS16.zip"
                    .to_string(),
                expected_sha256: "a".repeat(64),
                zip_size_bytes: None,
            },
        )
        .unwrap();
        assert_eq!(suggest_staged_version(&dir), "8.3.1");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn pin_release_persists_and_round_trips() {
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-test-{}", rand_suffix()));
        fs::create_dir_all(&dir).unwrap();

        assert!(by_version(&dir, "8.3.1").is_none());

        pin_release(
            &dir,
            XamppRelease {
                version: "8.3.1".to_string(),
                zip_name: "xampp-windows-x64-8.3.1-0-VS16.zip".to_string(),
                download_url: "https://example.invalid/xampp-windows-x64-8.3.1-0-VS16.zip"
                    .to_string(),
                expected_sha256: "a".repeat(64),
                zip_size_bytes: None,
            },
        )
        .unwrap();

        let resolved = by_version(&dir, "8.3.1").expect("pinned release");
        assert_eq!(resolved.expected_sha256, "a".repeat(64));

        // Builtin entry must still resolve alongside the pinned one.
        assert!(by_version(&dir, "8.2.12").is_some());

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pin_release_overwrites_existing_pin_for_same_version() {
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-test-{}", rand_suffix()));
        fs::create_dir_all(&dir).unwrap();

        let make = |sha: &str| XamppRelease {
            version: "8.3.2".to_string(),
            zip_name: "xampp-windows-x64-8.3.2-0-VS16.zip".to_string(),
            download_url: "https://example.invalid/xampp-windows-x64-8.3.2-0-VS16.zip".to_string(),
            expected_sha256: sha.to_string(),
            zip_size_bytes: None,
        };

        pin_release(&dir, make(&"1".repeat(64))).unwrap();
        pin_release(&dir, make(&"2".repeat(64))).unwrap();

        let releases = load_known_releases(&dir);
        let matching: Vec<_> = releases.iter().filter(|r| r.version == "8.3.2").collect();
        assert_eq!(
            matching.len(),
            1,
            "must not duplicate pins for the same version"
        );
        assert_eq!(matching[0].expected_sha256, "2".repeat(64));

        fs::remove_dir_all(&dir).ok();
    }

    fn rand_suffix() -> u64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    }
}
