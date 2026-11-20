//! Recorded/live release metadata and locally pinned choices. Archive trust
//! and extraction are implemented in `artifact`; no live install is changed.
use crate::component_version::{range_contains, ComponentVersion};
use crate::error::{MigrateError, Result};
use serde::{Deserialize, Serialize};

pub const VERSION_FEED: &str = "https://www.phpmyadmin.net/home_page/version.json";

#[derive(Clone, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub php_versions: String,
    #[serde(default)]
    pub mysql_versions: String,
    #[serde(default)]
    pub date: String,
}

#[derive(Serialize, Deserialize)]
pub struct ReleaseList {
    pub releases: Vec<Release>,
    #[serde(default)]
    pub recorded: String,
    #[serde(default)]
    pub source: String,
}

pub fn list(online: bool) -> Result<ReleaseList> {
    let mut list: ReleaseList = if online {
        // download client: proxy wanted
        let client = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|_| {
                MigrateError::Other("could not create phpMyAdmin release client".into())
            })?;
        let mut response = client
            .get(VERSION_FEED)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|_| {
                MigrateError::Other(
                    "could not read phpMyAdmin's version feed; use the recorded list offline"
                        .into(),
                )
            })?;
        if !response.status().is_success() {
            return Err(MigrateError::Other(
                "phpMyAdmin's version feed redirected; refusing to change metadata source".into(),
            ));
        }
        // Bound metadata before parsing, even when Content-Length is missing.
        let mut body = Vec::new();
        use std::io::Read;
        response.by_ref().take(1_048_577).read_to_end(&mut body)?;
        if body.len() > 1_048_576 {
            return Err(MigrateError::Other(
                "phpMyAdmin release metadata is too large".into(),
            ));
        }
        let mut list: ReleaseList = serde_json::from_slice(&body)?;
        list.recorded = chrono::Utc::now().date_naive().to_string();
        list.source = VERSION_FEED.into();
        list
    } else {
        serde_json::from_str(include_str!("../php_update/phpmyadmin-version.json"))?
    };
    let mut seen = std::collections::BTreeSet::new();
    for release in &list.releases {
        validate_metadata(release)?;
        if !seen.insert(&release.version) {
            return Err(MigrateError::Other(
                "phpMyAdmin feed contains duplicate releases".into(),
            ));
        }
    }
    list.releases
        .sort_by_key(|r| std::cmp::Reverse(ComponentVersion::parse_release(&r.version)));
    if list.releases.is_empty() {
        return Err(MigrateError::Other(
            "phpMyAdmin feed has no releases".into(),
        ));
    }
    Ok(list)
}

pub(crate) fn validate_metadata(release: &Release) -> Result<()> {
    super::artifact::archive_name(&release.version)?;
    let sample = ComponentVersion {
        major: 8,
        minor: 2,
        patch: 0,
        build: 0,
    };
    if range_contains(&release.php_versions, &sample).is_none()
        || range_contains(&release.mysql_versions, &sample).is_none()
        || release.date.parse::<chrono::NaiveDate>().is_err()
    {
        return Err(MigrateError::Other(
            "phpMyAdmin metadata has an unsupported range or release date".into(),
        ));
    }
    Ok(())
}

#[derive(Serialize)]
pub struct ReleaseChoice {
    #[serde(flatten)]
    pub release: Release,
    pub pinned: bool,
}

#[derive(Serialize)]
pub struct ReleaseChoices {
    pub releases: Vec<ReleaseChoice>,
    pub recorded: String,
    pub source: String,
}

pub fn choices(work: &std::path::Path, online: bool) -> Result<ReleaseChoices> {
    let pins = super::artifact::load_pins(work)?;
    let metadata = list(online)?;
    let mut releases: Vec<_> = metadata
        .releases
        .into_iter()
        .map(|release| {
            let pinned = pins.iter().any(|p| p.release.version == release.version);
            ReleaseChoice { release, pinned }
        })
        .collect();
    for pin in pins {
        if !releases
            .iter()
            .any(|r| r.release.version == pin.release.version)
        {
            releases.push(ReleaseChoice {
                release: pin.release,
                pinned: true,
            });
        }
    }
    releases
        .sort_by_key(|r| std::cmp::Reverse(ComponentVersion::parse_release(&r.release.version)));
    Ok(ReleaseChoices {
        releases,
        recorded: metadata.recorded,
        source: metadata.source,
    })
}
