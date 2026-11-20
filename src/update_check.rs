//! "Is there a newer XAMPP Toolbox?" Asked only when the person presses
//! Check for updates: nothing about this computer is sent, and nothing is
//! downloaded or installed. Releases are the project's GitHub releases.

use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::component_version::ComponentVersion;
use crate::error::{MigrateError, Result};

const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/ademcifci/xampp-migrate/releases/latest";
/// Release pages the app will open; anything else in the reply is ignored.
const RELEASE_PAGE_PREFIX: &str = "https://github.com/ademcifci/xampp-migrate/releases/";

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheck {
    pub current: String,
    pub latest: String,
    pub newer_available: bool,
    /// The release's page, when it's on the project's GitHub.
    pub release_url: Option<String>,
}

#[derive(Deserialize)]
struct LatestRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
}

fn version_of(tag: &str) -> Option<ComponentVersion> {
    ComponentVersion::parse_release(tag.trim().trim_start_matches(['v', 'V']))
}

fn compare(current: &str, body: &[u8]) -> Result<UpdateCheck> {
    let release: LatestRelease = serde_json::from_slice(body).map_err(|_| {
        MigrateError::Other("GitHub's reply about the latest release couldn't be read".into())
    })?;
    let latest = version_of(&release.tag_name).ok_or_else(|| {
        MigrateError::Other(format!(
            "the latest release is tagged {:?}, which isn't a version number",
            release.tag_name
        ))
    })?;
    let running = version_of(current).ok_or_else(|| {
        MigrateError::Other(format!(
            "this build's version {current:?} isn't a version number"
        ))
    })?;
    Ok(UpdateCheck {
        current: current.to_owned(),
        latest: release
            .tag_name
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_owned(),
        newer_available: latest > running,
        release_url: release
            .html_url
            .starts_with(RELEASE_PAGE_PREFIX)
            .then_some(release.html_url),
    })
}

/// `current` is the running build's version (`CARGO_PKG_VERSION`).
pub fn check(current: &str) -> Result<UpdateCheck> {
    // download client: proxy wanted
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("xampp-toolbox/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    let response = client
        .get(LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| {
            MigrateError::Other(format!("couldn't reach GitHub to check for updates: {e}"))
        })?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(MigrateError::Other(
            "no published XAMPP Toolbox release was found at github.com/ademcifci/xampp-migrate.              Either none is published yet, or the project moved to another repository,              in which case this build's update check needs updating"
                .into(),
        ));
    }
    if !response.status().is_success() {
        return Err(MigrateError::Other(format!(
            "GitHub answered HTTP {} to the update check",
            response.status().as_u16()
        )));
    }
    compare(
        current,
        crate::safety_io::read_text_limited(response, crate::safety_io::MAX_METADATA_BYTES)
            .map_err(|e| MigrateError::Other(e.to_string()))?
            .as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(tag: &str, url: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({ "tag_name": tag, "html_url": url })).unwrap()
    }

    #[test]
    fn a_higher_tag_is_newer_and_only_project_release_pages_are_offered() {
        let page = format!("{RELEASE_PAGE_PREFIX}tag/v0.12.0");
        let newer = compare("0.11.0", &reply("v0.12.0", &page)).unwrap();
        assert!(newer.newer_available);
        assert_eq!(newer.latest, "0.12.0");
        assert_eq!(newer.release_url.as_deref(), Some(page.as_str()));
        assert!(
            !compare("0.11.0", &reply("0.11.0", &page))
                .unwrap()
                .newer_available
        );
        assert!(
            !compare("0.12.1", &reply("v0.12.0", &page))
                .unwrap()
                .newer_available
        );
        // Numeric, not text, order.
        assert!(
            compare("0.9.0", &reply("v0.10.0", &page))
                .unwrap()
                .newer_available
        );
        assert_eq!(
            compare("0.11.0", &reply("v0.12.0", "https://evil.example/x"))
                .unwrap()
                .release_url,
            None
        );
    }

    #[test]
    fn unreadable_replies_and_tags_are_errors_not_no_update() {
        assert!(compare("0.11.0", b"not json").is_err());
        assert!(compare("0.11.0", &reply("nightly", "")).is_err());
    }
}
