//! Ensure Apache loads PHP's copies of shared DLLs (nghttp2, libssh2, …)
//! before PHP extensions such as curl. Same logic as PHP-only prepare/switch.

use std::path::Path;

use crate::error::Result;
use crate::php_update::prepare::{enabled_extensions, extension_file_name, shared_dlls};
use crate::php_update::preload;

/// Updates `apache/conf/extra/httpd-xampp.conf` under `xampp_root` when PHP's
/// copies of DLLs Apache also ships are newer or required. Returns the DLL
/// names added to the managed preload block.
pub fn apply(xampp_root: &Path) -> Result<Vec<String>> {
    let php = xampp_root.join("php");
    let conf = xampp_root.join("apache/conf/extra/httpd-xampp.conf");
    if !php.join("php.ini").is_file() || !conf.is_file() {
        return Ok(Vec::new());
    }
    let ini = std::fs::read_to_string(php.join("php.ini"))?;
    let extension_files: Vec<String> = enabled_extensions(&ini)
        .iter()
        .map(|e| extension_file_name(e))
        .collect();
    let preloads: Vec<String> = shared_dlls(
        &xampp_root.join("apache/bin"),
        &php,
        &extension_files,
    )
    .into_iter()
    .filter(|d| d.preload)
    .map(|d| d.name)
    .collect();
    if preloads.is_empty() {
        return Ok(Vec::new());
    }
    let before = std::fs::read_to_string(&conf)?;
    let after = preload::reconcile(&before, xampp_root, &preloads)?;
    if after != before {
        crate::safety_io::atomic_write(&conf, after.as_bytes())?;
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
