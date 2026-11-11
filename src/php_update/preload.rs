//! Reconcile only the updater-owned DLL preloads, preserving custom directives.
use crate::{MigrateError, Result};
use std::path::Path;

const LEGACY: &str =
    "# Added by xampp-toolbox's PHP update: PHP's newer copies of DLLs Apache also ships.";
const BEGIN: &str = "# BEGIN xampp-toolbox PHP DLL preloads";
const END: &str = "# END xampp-toolbox PHP DLL preloads";
const CORE: &[&str] = &["php8ts.dll", "libpq.dll", "libsqlite3.dll"];

#[derive(Debug)]
pub(crate) struct Plan {
    pub before: String,
    pub after: String,
    pub test_preloads: Vec<String>,
}

fn php_dll(line: &str, root: &Path) -> Option<String> {
    let line = line.trim();
    let (directive, argument) = line.split_once(char::is_whitespace)?;
    if !directive.eq_ignore_ascii_case("LoadFile") {
        return None;
    }
    let argument = argument.trim();
    let (path, tail) = if let Some(quoted) = argument.strip_prefix('"') {
        quoted.split_once('"')?
    } else {
        argument
            .split_once(char::is_whitespace)
            .unwrap_or((argument, ""))
    };
    if !tail.trim().is_empty() && !tail.trim_start().starts_with('#') {
        return None;
    }
    let path = path.replace('\\', "/");
    let name = path.rsplit('/').next()?;
    if !super::inventory::config_path_is(&path, root, &["php", name]) {
        return None;
    }
    (name.to_ascii_lowercase().ends_with(".dll")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
    .then(|| name.to_owned())
}

pub(crate) fn reconcile(text: &str, root: &Path, preloads: &[String]) -> Result<String> {
    let mut kept = String::new();
    let mut explicit = false;
    let mut legacy = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if explicit {
            if trimmed == END {
                explicit = false;
                continue;
            }
            if php_dll(line, root)
                .is_none_or(|dll| CORE.contains(&dll.to_ascii_lowercase().as_str()))
            {
                return Err(MigrateError::GateBlocked("the updater's DLL preload block was edited or is malformed; review httpd-xampp.conf before preparing".into()));
            }
            continue;
        }
        if trimmed == BEGIN {
            explicit = true;
            legacy = false;
            continue;
        }
        if trimmed == END {
            return Err(MigrateError::GateBlocked(
                "unexpected end of the updater's DLL preload block; review httpd-xampp.conf".into(),
            ));
        }
        if trimmed == LEGACY {
            legacy = true;
            continue;
        }
        if legacy
            && php_dll(line, root)
                .is_some_and(|dll| !CORE.contains(&dll.to_ascii_lowercase().as_str()))
        {
            continue;
        }
        legacy = false;
        kept.push_str(line);
    }
    if explicit {
        return Err(MigrateError::GateBlocked(
            "the updater's DLL preload block has no end marker; review httpd-xampp.conf".into(),
        ));
    }
    let present: Vec<String> = kept
        .lines()
        .filter_map(|l| php_dll(l, root))
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let mut missing = Vec::new();
    for dll in preloads {
        if !dll
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            || !dll.to_ascii_lowercase().ends_with(".dll")
        {
            return Err(MigrateError::GateBlocked(
                "invalid prepared DLL preload name; prepare again".into(),
            ));
        }
        if !present.contains(&dll.to_ascii_lowercase())
            && !missing
                .iter()
                .any(|s: &&String| s.eq_ignore_ascii_case(dll))
        {
            missing.push(dll);
        }
    }
    if missing.is_empty() {
        return Ok(kept);
    }
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::new();
    let mut inserted = false;
    for line in kept.split_inclusive('\n') {
        if !inserted
            && php_dll(line, root).is_some_and(|dll| dll.eq_ignore_ascii_case("php8ts.dll"))
        {
            out.push_str(BEGIN);
            out.push_str(newline);
            for dll in &missing {
                out.push_str(&format!(
                    "LoadFile \"{}/php/{dll}\"{newline}",
                    root.to_string_lossy().replace('\\', "/")
                ));
            }
            out.push_str(END);
            out.push_str(newline);
            inserted = true;
        }
        out.push_str(line);
    }
    if !inserted {
        return Err(MigrateError::GateBlocked(
            "httpd-xampp.conf has no LoadFile line for this installation's php8ts.dll".into(),
        ));
    }
    Ok(out)
}

/// The DLLs `text`'s updater-owned lines preload (the marked block and the
/// legacy marked lines), in order. Errors as `reconcile` does on a damaged block.
pub(crate) fn managed_preloads(text: &str, root: &Path) -> Result<Vec<String>> {
    reconcile(text, root, &[])?;
    let mut out: Vec<String> = Vec::new();
    let (mut explicit, mut legacy) = (false, false);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == BEGIN {
            explicit = true;
            continue;
        }
        if trimmed == END {
            explicit = false;
            continue;
        }
        if trimmed == LEGACY {
            legacy = true;
            continue;
        }
        let dll = php_dll(line, root);
        let managed = explicit
            || (legacy
                && dll
                    .as_ref()
                    .is_some_and(|d| !CORE.contains(&d.to_ascii_lowercase().as_str())));
        if !managed {
            legacy = false;
            continue;
        }
        if let Some(dll) = dll.filter(|d| !out.iter().any(|o| o.eq_ignore_ascii_case(d))) {
            out.push(dll);
        }
    }
    Ok(out)
}

/// `current` with its updater-owned preloads put back as they were in
/// `before`; every other line of `current` is kept.
pub(crate) fn restore_managed(current: &str, before: &str, root: &Path) -> Result<String> {
    reconcile(current, root, &managed_preloads(before, root)?)
}

pub(crate) fn plan(root: &Path, prepared: &Path, preloads: &[String]) -> Result<Plan> {
    let before = std::fs::read_to_string(root.join("apache/conf/extra/httpd-xampp.conf"))?;
    let after = reconcile(&before, root, preloads)?;
    let mut test_preloads = Vec::new();
    for dll in after.lines().filter_map(|line| php_dll(line, root)) {
        if !prepared.join(&dll).is_file() {
            return Err(MigrateError::GateBlocked(format!("Apache's planned LoadFile references {dll}, which is absent from the target PHP. An unmarked/custom preload requires manual review; no live configuration was changed.")));
        }
        if !CORE.contains(&dll.to_ascii_lowercase().as_str())
            && !test_preloads
                .iter()
                .any(|s: &String| s.eq_ignore_ascii_case(&dll))
        {
            test_preloads.push(dll);
        }
    }
    Ok(Plan {
        before,
        after,
        test_preloads,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const STOCK: &str =
        "LoadFile \"C:/fixture/php/php8ts.dll\"\r\nLoadFile \"C:/fixture/php/libpq.dll\"\r\n";
    #[test]
    fn config_naming_another_root_is_refused_unless_matched_against_that_root() {
        // Lines from the stock XAMPP 8.2.0 ZIP, rewritten to production's root
        // the way a promotion preview is. Matching them against the preview
        // directory finds no php8ts.dll anchor (the VM's Assembly-preview error).
        let conf = "LoadFile \"D:/xampp/php/php8ts.dll\"
LoadFile \"D:/xampp/php/libpq.dll\"
";
        let want = vec!["libssh2.dll".to_string()];
        let err = reconcile(conf, Path::new("D:/work/preview"), &want).unwrap_err();
        assert!(err.to_string().contains("no LoadFile line"));
        let ok = reconcile(conf, Path::new("D:/xampp"), &want).unwrap();
        assert!(ok.contains("LoadFile \"D:/xampp/php/libssh2.dll\""));
    }
    #[test]
    fn replaces_legacy_icu71_with_target_icu_and_preserves_custom_lines_and_crlf() {
        assert_eq!(
            php_dll(
                "LoadFile /fixture/php/icuuc74.dll # keep",
                Path::new("C:/fixture")
            ),
            Some("icuuc74.dll".into())
        );
        assert!(php_dll(
            "LoadFile D:/fixture/php/icuuc74.dll",
            Path::new("C:/fixture")
        )
        .is_none());
        let source = format!("# custom\r\nLoadFile \"C:/custom/keep.dll\"\r\n{LEGACY}\r\nLoadFile \"C:/fixture/php/icudt71.dll\"\r\nLoadFile \"C:/fixture/php/icuuc71.dll\"\r\n{STOCK}");
        let updated = reconcile(
            &source,
            Path::new("C:/fixture"),
            &["icudt74.dll".into(), "icuuc74.dll".into()],
        )
        .unwrap();
        assert!(!updated.contains("71.dll"));
        assert!(updated.contains("C:/custom/keep.dll"));
        assert!(updated.ends_with(STOCK));
        assert!(updated.find("icudt74.dll").unwrap() < updated.find("icuuc74.dll").unwrap());
        assert_eq!(
            updated,
            reconcile(
                &updated,
                Path::new("C:/fixture"),
                &["icudt74.dll".into(), "icuuc74.dll".into()]
            )
            .unwrap()
        );
        let cleared = reconcile(&updated, Path::new("C:/fixture"), &[]).unwrap();
        assert!(!cleared.contains("74.dll"));
        assert!(cleared.ends_with(STOCK));
        assert!(reconcile(
            &format!("{BEGIN}\nLoadFile \"C:/fixture/php/old.dll\"\n"),
            Path::new("C:/fixture"),
            &[]
        )
        .is_err());
        assert!(reconcile(
            &format!("{BEGIN}\nInclude custom.conf\n{END}\n"),
            Path::new("C:/fixture"),
            &[]
        )
        .is_err());
    }

    #[test]
    fn restoring_the_managed_block_keeps_later_edits() {
        let root = Path::new("C:/fixture");
        let before = format!("{LEGACY}\r\nLoadFile \"C:/fixture/php/icudt71.dll\"\r\n{STOCK}");
        let switched = reconcile(&before, root, &["icudt74.dll".into()]).unwrap();
        assert_eq!(
            managed_preloads(&before, root).unwrap(),
            vec!["icudt71.dll"]
        );
        assert_eq!(
            managed_preloads(&switched, root).unwrap(),
            vec!["icudt74.dll"]
        );
        let edited = format!("Alias /extra \"C:/extra\"\r\n{switched}");
        let restored = restore_managed(&edited, &before, root).unwrap();
        assert!(restored.starts_with("Alias /extra"), "{restored}");
        assert!(
            restored.contains("icudt71.dll") && !restored.contains("icudt74.dll"),
            "{restored}"
        );
        assert_eq!(
            restore_managed(&edited, STOCK, root).unwrap(),
            format!("Alias /extra \"C:/extra\"\r\n{STOCK}")
        );
        let damaged = format!("{BEGIN}\r\nInclude custom.conf\r\n{END}\r\n{STOCK}");
        assert!(restore_managed(&damaged, &before, root).is_err());
    }

    #[test]
    fn custom_missing_dll_blocks_before_mutation_and_managed_empty_replacement_is_validated() {
        let dir =
            std::env::temp_dir().join(format!("xampp-preload-{:016x}", rand::random::<u64>()));
        let root = dir.join("install");
        let prepared = dir.join("prepared");
        std::fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
        std::fs::create_dir_all(&prepared).unwrap();
        let path = root.join("apache/conf/extra/httpd-xampp.conf");
        let fwd = root.to_string_lossy().replace('\\', "/");
        let stock = format!("LoadFile \"{fwd}/php/php8ts.dll\"\n");
        std::fs::write(prepared.join("php8ts.dll"), "fixture").unwrap();
        let custom = format!("LoadFile \"{fwd}/php/icudt71.dll\"\n{stock}");
        std::fs::write(&path, &custom).unwrap();
        assert!(plan(&root, &prepared, &[])
            .unwrap_err()
            .to_string()
            .contains("icudt71.dll"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), custom);
        let legacy = format!("{LEGACY}\nLoadFile \"{fwd}/php/icudt71.dll\"\n{stock}");
        std::fs::write(&path, &legacy).unwrap();
        let planned = plan(&root, &prepared, &[]).unwrap();
        assert_eq!(planned.after, stock);
        assert!(planned.test_preloads.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy);
        std::fs::write(prepared.join("icudt74.dll"), "target fixture").unwrap();
        let target = plan(&root, &prepared, &["icudt74.dll".into()]).unwrap();
        assert!(!target.after.contains("icudt71.dll"));
        assert_eq!(target.test_preloads, vec!["icudt74.dll"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
