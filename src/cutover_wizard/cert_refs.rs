//! Refuses a promotion preview whose Apache config names a certificate, key or
//! chain file that won't exist once the preview becomes the live install.
//!
//! The preview takes the new XAMPP's configs plus production's carried
//! `httpd-vhosts.conf` and this tool's own HTTPS files. A hand-made
//! certificate (for example `apache/ssl/localhost/server.crt`) is outside what
//! is carried, so a carried vhost pointing at it would leave Apache unable to
//! start after the swap. Catching it here turns that into a clear refusal
//! before any downtime.

use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

const DIRECTIVES: &[&str] = &[
    "sslcertificatefile",
    "sslcertificatekeyfile",
    "sslcertificatechainfile",
    "sslcacertificatefile",
];

/// Certificate files the configs under `preview` reference that aren't there.
/// Paths under `production_root` (and the stock `/xampp/...` form) are looked
/// up in the preview, which becomes the production folder; relative paths are
/// relative to the ServerRoot (`apache`); anything else is looked up as written.
pub fn missing_certificate_files(preview: &Path, production_root: &Path) -> Vec<String> {
    let conf_dir = preview.join("apache").join("conf");
    let mut missing = std::collections::BTreeSet::new();
    for entry in walkdir::WalkDir::new(&conf_dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter(|e| {
            e.path()
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("conf"))
        })
    {
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        for line in text.lines() {
            let Some(value) = directive_value(line) else {
                continue;
            };
            let resolved = resolve(&value, preview, production_root);
            if !resolved.is_file() {
                missing.insert(value);
            }
        }
    }
    missing.into_iter().collect()
}

pub fn require_referenced_certificates(preview: &Path, production_root: &Path) -> Result<()> {
    let missing = missing_certificate_files(preview, production_root);
    if missing.is_empty() {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "the new Apache config refers to certificate files that wouldn't exist after the upgrade ({}). \
         Apache couldn't start with them. Move those files into the install (for example under \
         apache/conf) and update the config, or set up Local HTTPS again so this tool's own \
         certificate is used, then run Assembly preview again",
        crate::config_diff::short_list(&missing)
    )))
}

/// The value of an active `SSLCertificate*File` line, quotes removed.
fn directive_value(line: &str) -> Option<String> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let (name, rest) = line.split_once(char::is_whitespace)?;
    if !DIRECTIVES.contains(&name.to_ascii_lowercase().as_str()) {
        return None;
    }
    let rest = rest.trim();
    let value = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => rest.split_whitespace().next()?,
    };
    // `${VAR}` values can't be resolved here.
    (!value.is_empty() && !value.contains("${")).then(|| value.to_string())
}

fn resolve(value: &str, preview: &Path, production_root: &Path) -> PathBuf {
    let norm = |s: &str| s.replace('\\', "/");
    let value_n = norm(value);
    let prod_n = norm(&production_root.to_string_lossy());
    let prod_n = prod_n.trim_end_matches('/');
    let lower = value_n.to_ascii_lowercase();
    if lower.starts_with(&prod_n.to_ascii_lowercase())
        && value_n[prod_n.len()..].starts_with('/')
    {
        return preview.join(&value_n[prod_n.len() + 1..]);
    }
    if let Some(rest) = lower
        .strip_prefix("/xampp/")
        .map(|_| &value_n["/xampp/".len()..])
    {
        return preview.join(rest);
    }
    let p = Path::new(&value_n);
    if p.is_absolute() || value_n.chars().nth(1) == Some(':') {
        return p.to_path_buf();
    }
    preview.join("apache").join(&value_n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("certrefs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("apache/conf/extra")).unwrap();
        p
    }

    #[test]
    fn a_carried_vhost_naming_a_hand_made_certificate_is_refused() {
        let (preview, prod) = (root("pv"), PathBuf::from("D:/xampp"));
        std::fs::create_dir_all(preview.join("apache/conf/ssl.crt")).unwrap();
        std::fs::write(preview.join("apache/conf/ssl.crt/server.crt"), "x").unwrap();
        std::fs::write(
            preview.join("apache/conf/extra/httpd-ssl.conf"),
            "SSLCertificateFile \"conf/ssl.crt/server.crt\"\n# SSLCertificateKeyFile \"conf/nope.key\"\n",
        )
        .unwrap();
        std::fs::write(
            preview.join("apache/conf/extra/httpd-vhosts.conf"),
            "<VirtualHost *:443>\n  SSLCertificateFile \"D:/xampp/apache/ssl/localhost/server.crt\"\n  SSLCertificateKeyFile \"/xampp/apache/ssl/localhost/server.key\"\n</VirtualHost>\n",
        )
        .unwrap();
        let missing = missing_certificate_files(&preview, &prod);
        assert_eq!(
            missing,
            [
                "/xampp/apache/ssl/localhost/server.key",
                "D:/xampp/apache/ssl/localhost/server.crt"
            ]
        );
        assert!(require_referenced_certificates(&preview, &prod).is_err());

        // Once the files are in the preview (production's path, relocated), it passes.
        std::fs::create_dir_all(preview.join("apache/ssl/localhost")).unwrap();
        for f in ["server.crt", "server.key"] {
            std::fs::write(preview.join("apache/ssl/localhost").join(f), "x").unwrap();
        }
        assert!(require_referenced_certificates(&preview, &prod).is_ok());
        let _ = std::fs::remove_dir_all(&preview);
    }
}
