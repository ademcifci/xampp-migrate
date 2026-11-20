//! Bounded, read-only hints for sites that used to live below a URL prefix.
use crate::{MigrateError, Result};
use serde::Serialize;
use std::{collections::BTreeMap, io::Read, path::Path};

#[derive(Debug, Clone, Serialize)]
pub struct PathSuggestion {
    pub prefix: String,
    pub examples: Vec<String>,
}

/// For a new or edited site: valid, distinct, and not hiding a real file or
/// folder in the site.
pub fn validate_prefixes(prefixes: &[String], folder: &Path) -> Result<Vec<String>> {
    let out = validate_prefix_syntax(prefixes)?;
    if !overlapping_prefixes(&out, folder).is_empty() {
        return Err(MigrateError::GateBlocked("A compatibility path overlaps an existing file or folder, or its location could not be checked. Choose another path to avoid hiding site content.".into()));
    }
    Ok(out)
}

/// The prefixes (normalised, as `validate_prefix_syntax` returns them)
/// that a real file or folder in `folder` now sits at, or whose place
/// can't be checked. A saved site's prefix can come to overlap when the
/// site gains that folder later.
pub fn overlapping_prefixes(normalized: &[String], folder: &Path) -> Vec<String> {
    normalized
        .iter()
        .filter(|p| !matches!(folder.join(p.trim_matches('/')).try_exists(), Ok(false)))
        .cloned()
        .collect()
}

/// Valid and distinct, without looking at the site's files: used when the
/// config is written again for sites already saved, so a folder one site
/// gained later doesn't stop every other site from being changed.
pub fn validate_prefix_syntax(prefixes: &[String]) -> Result<Vec<String>> {
    let invalid = |message: &str| MigrateError::GateBlocked(message.into());
    if prefixes.len() > 8 {
        return Err(invalid("Use at most eight compatibility paths."));
    }
    let mut out: Vec<String> = Vec::new();
    for prefix in prefixes {
        let raw = prefix.trim();
        let body = raw.strip_prefix('/').unwrap_or(raw);
        let parts: Vec<_> = body.strip_suffix('/').unwrap_or(body).split('/').collect();
        if !raw.starts_with('/')
            || raw.len() > 256
            || parts.len() > 8
            || parts.iter().any(|p| {
                p.is_empty()
                    || !p
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
        {
            return Err(invalid("Use a URL path such as /dashboard/. Only letters, numbers, hyphens, underscores and separating slashes are supported."));
        }
        let normalized = format!("/{}/", parts.join("/"));
        if out
            .iter()
            .any(|p| p.starts_with(&normalized) || normalized.starts_with(p))
        {
            return Err(invalid(
                "Compatibility paths must be distinct and must not contain one another.",
            ));
        }
        out.push(normalized);
    }
    Ok(out)
}

/// Never execute scripts, follow links or read an unbounded project tree.
pub fn scan(folder: &Path) -> (Vec<PathSuggestion>, String) {
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut files = 0;
    let mut bytes = 0;
    let mut incomplete = false;
    let mut entries = 0;
    let mut references = 0;
    let reference =
        regex::Regex::new(r#"["'(]\s*(/[^/\s"'()<>?#][^\s"'()<>?#]*)(?:[?#][^\s"'()<>]*)?["')]"#)
            .unwrap();
    let canonical = match folder.canonicalize() {
        Ok(path) => path,
        Err(_) => return (vec![], "Site paths could not be inspected. Application-generated URLs and base-URL settings require manual review.".into()),
    };
    'files: for entry in walkdir::WalkDir::new(folder)
        .max_depth(4)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || (!e.file_name().to_string_lossy().starts_with('.')
                    && !matches!(
                        e.file_name().to_str(),
                        Some("node_modules" | "vendor" | "cache" | "logs")
                    ))
        })
    {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => {
                incomplete = true;
                continue;
            }
        };
        entries += 1;
        if entries > 2000 {
            incomplete = true;
            break;
        }
        if entry.path_is_symlink() || !entry.file_type().is_file() {
            continue;
        }
        let extension = entry
            .path()
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(extension.as_str(), "html" | "htm" | "php" | "css" | "js") {
            continue;
        }
        if !entry
            .path()
            .canonicalize()
            .is_ok_and(|p| p.starts_with(&canonical))
        {
            incomplete = true;
            continue;
        }
        if files >= 200 || bytes >= 4 * 1024 * 1024 {
            incomplete = true;
            break;
        }
        files += 1;
        let mut content = Vec::new();
        let limit = (4 * 1024 * 1024 - bytes).min(1024 * 1024);
        let read = std::fs::File::open(entry.path())
            .and_then(|f| f.take(limit as u64).read_to_end(&mut content));
        match read {
            Ok(n) => {
                bytes += n;
                if n == limit {
                    incomplete = true;
                }
            }
            Err(_) => {
                incomplete = true;
                continue;
            }
        }
        let text = match std::str::from_utf8(&content) {
            Ok(text) => text,
            Err(_) => {
                incomplete = true;
                continue;
            }
        };
        for capture in reference.captures_iter(text) {
            references += 1;
            if references > 1000 {
                incomplete = true;
                break 'files;
            }
            let url = &capture[1];
            if url.len() > 1024 || url.contains(['%', '\\', ':']) {
                continue;
            }
            let parts: Vec<_> = url.trim_start_matches('/').split('/').collect();
            if parts
                .iter()
                .any(|p| p.is_empty() || *p == "." || *p == "..")
            {
                continue;
            }
            if folder.join(parts.join("/")).exists() {
                continue;
            }
            for split in 1..parts.len().min(9) {
                let target = folder.join(parts[split..].join("/"));
                if !target.is_file()
                    || !target
                        .canonicalize()
                        .is_ok_and(|p| p.starts_with(&canonical))
                {
                    continue;
                }
                let prefix = format!("/{}/", parts[..split].join("/"));
                if validate_prefixes(std::slice::from_ref(&prefix), folder).is_err() {
                    continue;
                }
                if groups.len() >= 8 && !groups.contains_key(&prefix) {
                    incomplete = true;
                    break;
                }
                let examples = groups.entry(prefix).or_default();
                let example = format!(
                    "{}: {url}",
                    entry
                        .path()
                        .strip_prefix(folder)
                        .unwrap_or(entry.path())
                        .display()
                );
                if examples.len() < 3 && !examples.contains(&example) {
                    examples.push(example);
                }
                break;
            }
        }
    }
    let note = format!("Inspected {files} HTML/PHP/CSS/JavaScript files within four folder levels{}. This is a static check; generated URLs, redirects and application/database base-URL settings still need review.", if incomplete { " (some content was skipped or a scan limit was reached)" } else { "" });
    (
        groups
            .into_iter()
            .map(|(prefix, examples)| PathSuggestion { prefix, examples })
            .collect(),
        note,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(std::path::PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("site-path-hints-{:016x}", rand::random::<u64>()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn write(&self, path: &str, contents: &str) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn detects_missing_prefix_only_when_the_stripped_asset_exists() {
        let f = Fixture::new();
        f.write("stylesheets/all.css", "body {}");
        f.write("images/logo.svg", "<svg/>");
        f.write("index.html", r#"<link href="/dashboard/stylesheets/all.css?v=1"><img src="/dashboard/images/logo.svg"><img src="/missing/no.png"><img src="//cdn.test/logo.svg"><a href="/dashboard/faq.html">FAQ</a>"#);
        let (suggestions, note) = scan(&f.0);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].prefix, "/dashboard/");
        assert_eq!(suggestions[0].examples.len(), 2);
        assert!(suggestions[0].examples[0].contains("index.html"));
        assert!(note.contains("static check"));
        f.write("dashboard/stylesheets/all.css", "already available");
        f.write("dashboard/images/logo.svg", "already available");
        assert!(
            scan(&f.0).0.is_empty(),
            "existing URL paths must not suggest shadowing content"
        );
    }

    #[test]
    fn prefixes_cannot_inject_config_traverse_or_shadow_content() {
        let f = Fixture::new();
        f.write("images/logo.svg", "image");
        for bad in [
            "/",
            "relative",
            "//dashboard/",
            "/a//b/",
            "/../",
            "/%2e%2e/",
            "/x?y/",
            "/x\"/",
            "/x\nAlias/",
            "/images/",
        ] {
            assert!(validate_prefixes(&[bad.into()], &f.0).is_err(), "{bad:?}");
        }
        assert_eq!(
            validate_prefixes(&["/dashboard".into()], &f.0).unwrap(),
            vec!["/dashboard/"]
        );
        assert!(validate_prefixes(&["/old/".into(), "/old/nested/".into()], &f.0).is_err());
    }

    #[test]
    fn scan_skips_dependencies_and_never_executes_php() {
        let f = Fixture::new();
        f.write("img/logo.svg", "image");
        f.write("vendor/template.php", r#"'/old/img/logo.svg'"#);
        f.write(
            "index.php",
            r#"<?php file_put_contents('EXECUTED', 'no'); ?><img src='/old/img/logo.svg'>"#,
        );
        let (suggestions, _) = scan(&f.0);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].examples.len(), 1);
        assert!(!f.0.join("EXECUTED").exists());
    }
}
