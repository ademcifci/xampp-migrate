//! Release metadata only. Pin/download/switch are deliberately unavailable
//! until the dual-hash trust and preparation stages have been implemented.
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
        let client = reqwest::blocking::Client::builder()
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
    for release in &list.releases {
        if ComponentVersion::parse_release(&release.version).is_none()
            || range_contains(
                &release.php_versions,
                &ComponentVersion {
                    major: 8,
                    minor: 2,
                    patch: 0,
                    build: 0,
                },
            )
            .is_none()
        {
            return Err(MigrateError::Other(
                "phpMyAdmin feed contains an unsupported version or PHP range".into(),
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
