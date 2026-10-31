//! Offline snapshot of phpMyAdmin's published PHP ranges. Unknown versions
//! are reported as unverified, never assumed compatible. Refresh this data
//! alongside the support table until the release-discovery mode is built.
use serde::Deserialize;

use super::PhpVersion;
use crate::component_version::range_contains;

#[derive(Deserialize)]
struct Metadata {
    recorded: String,
    source: String,
    releases: Vec<Release>,
}

#[derive(Deserialize)]
struct Release {
    version: String,
    php_versions: String,
}


pub(crate) fn warning(installed: &str, php: &PhpVersion) -> Option<String> {
    let metadata: Metadata = serde_json::from_str(include_str!("phpmyadmin-version.json")).ok()?;
    let parsed = PhpVersion::parse(installed);
    let release = metadata.releases.iter().find(|r| {
        parsed
            .zip(PhpVersion::parse(&r.version))
            .is_some_and(|(a, b)| (a.major, a.minor) == (b.major, b.minor) && a <= b)
    });
    let Some(release) = release else {
        return Some(format!("phpMyAdmin {installed}'s support for PHP {php} is unverified in this app's {} metadata. Check {} before updating PHP.", metadata.recorded, metadata.source));
    };
    match range_contains(&release.php_versions, php) {
        Some(false) => Some(format!(
            "phpMyAdmin {installed}: the published PHP range for this branch's latest recorded release ({}) is {}; PHP {php} is outside it. Check phpMyAdmin compatibility before updating PHP (metadata {}, {}).",
            release.version, release.php_versions, metadata.recorded, metadata.source
        )),
        Some(true) if installed == release.version => None,
        _ => Some(format!(
            "phpMyAdmin {installed} is not the release covered by this app's {} compatibility metadata ({} supports PHP {}). Verify or update phpMyAdmin before using PHP {php}. Source: {}.",
            metadata.recorded, release.version, release.php_versions, metadata.source
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_published_bounds_and_does_not_assume_unknown_versions_work() {
        let php = |v| PhpVersion::parse(v).unwrap();
        assert_eq!(range_contains(">=7.2,<8.4", &php("8.3.30")), Some(true));
        assert_eq!(range_contains(">=7.2,<8.4", &php("8.4.0")), Some(false));
        assert_eq!(range_contains(">=7.2,<8.4", &php("7.1.99")), Some(false));
        assert_eq!(range_contains(">=7.2 || <8.4", &php("8.3.30")), None);
        assert!(warning("5.2.3", &php("8.3.30")).is_none());
        assert!(warning("5.2.3", &php("8.4.0")).unwrap().contains("outside"));
        assert!(warning("5.2.2", &php("8.5.0")).unwrap().contains("outside"));
        assert!(warning("5.2.1", &php("8.2.35")).is_some());
        assert!(warning("5.3.0", &php("8.4.0"))
            .unwrap()
            .contains("unverified"));
        assert!(warning("unknown", &php("8.4.0"))
            .unwrap()
            .contains("unverified"));
    }
}
