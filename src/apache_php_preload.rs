//! Ensure Apache loads PHP's copies of shared DLLs (nghttp2, libssh2, …)
//! before PHP extensions such as curl. Same logic as PHP-only prepare/switch.

use std::path::Path;

use crate::error::Result;
use crate::php_update::preload;
use crate::php_update::prepare::{enabled_extensions, extension_file_name, shared_dlls};

/// Updates `apache/conf/extra/httpd-xampp.conf` under `xampp_root` when PHP's
/// copies of DLLs Apache also ships are newer or required. Returns the DLL
/// names added to the managed preload block.
pub fn apply(xampp_root: &Path) -> Result<Vec<String>> {
    apply_with_config_root(xampp_root, xampp_root)
}

/// As [`apply`], for a tree whose `httpd-xampp.conf` names `config_root`
/// instead of `xampp_root` (a promotion preview rewritten to production's
/// paths). Files are read from `xampp_root`; config paths are matched and
/// written against `config_root`.
pub fn apply_with_config_root(xampp_root: &Path, config_root: &Path) -> Result<Vec<String>> {
    let php = xampp_root.join("php");
    let conf = xampp_root.join("apache/conf/extra/httpd-xampp.conf");
    let rec = |event: &str, msg: &str| crate::diagnostics::record(event, "apache_php_preload", msg);
    if !php.join("php.ini").is_file() || !conf.is_file() {
        rec(
            "skipped",
            &format!(
                "php.ini or httpd-xampp.conf missing under {} (php.ini: {}, conf: {})",
                xampp_root.display(),
                php.join("php.ini").is_file(),
                conf.is_file()
            ),
        );
        return Ok(Vec::new());
    }
    // Either may be ANSI (Windows-1252, older Notepad): read as such, and
    // the config written back the same way. Errors name the file.
    let (ini, _) = crate::error::read_text_file(&php.join("php.ini"))?;
    let extension_files: Vec<String> = enabled_extensions(&ini)
        .iter()
        .map(|e| extension_file_name(e))
        .collect();
    let preloads: Vec<String> = shared_dlls(&xampp_root.join("apache/bin"), &php, &extension_files)
        .into_iter()
        .filter(|d| d.preload)
        .map(|d| d.name)
        .collect();
    if preloads.is_empty() {
        rec(
            "nothing_to_preload",
            &format!(
                "no shared DLLs need preloading under {}",
                xampp_root.display()
            ),
        );
        return Ok(Vec::new());
    }
    let (before, encoding) = crate::error::read_text_file(&conf)?;
    rec(
        "reconcile_started",
        &format!(
            "files under {}, config paths matched against {}, wanted preloads: {}",
            xampp_root.display(),
            config_root.display(),
            preloads.join(", ")
        ),
    );
    let after = match preload::reconcile(&before, config_root, &preloads) {
        Ok(after) => after,
        Err(e) => {
            let load_files: Vec<&str> = before
                .lines()
                .map(str::trim)
                .filter(|l| l.to_ascii_lowercase().starts_with("loadfile"))
                .collect();
            rec(
                "reconcile_failed",
                &format!(
                    "{e}; config paths matched against {}; LoadFile lines in {}: {:?}",
                    config_root.display(),
                    conf.display(),
                    load_files
                ),
            );
            return Err(e);
        }
    };
    rec(
        "reconcile_done",
        &format!(
            "httpd-xampp.conf {}",
            if after != before {
                "updated"
            } else {
                "already up to date"
            }
        ),
    );
    if after != before {
        let bytes = encoding
            .encode(&after)
            .map_err(|e| crate::error::MigrateError::Other(format!("{}: {e}", conf.display())))?;
        crate::safety_io::atomic_write(&conf, &bytes)
            .map_err(|e| crate::error::MigrateError::io_at(&conf, &e))?;
    }
    Ok(preloads)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_noop_when_configs_missing() {
        let dir = std::env::temp_dir().join(format!(
            "xampp-preload-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(apply(&dir).unwrap().is_empty());
    }
}
