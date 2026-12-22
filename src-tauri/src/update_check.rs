//! Notify-only update checker (`Settings -> About`, spec section 14).
//!
//! - Reads the latest release tag from `defaults::UPDATE_REPO_API_URL`.
//! - Fails silently (`None`) if the repo is still a placeholder (`OWNER/tally`), returns 404,
//!   times out, or the user is offline.
//! - Never downloads or installs anything automatically.

use crate::defaults::UPDATE_REPO_API_URL;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use std::time::Duration;

const UPDATE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateNotice {
    pub current_version: String,
    pub latest_version: String,
    pub release_url: String,
}

#[derive(Debug, Deserialize)]
struct ReleaseResponse {
    tag_name: Option<String>,
    html_url: Option<String>,
}

/// Parses numeric semver parts (`"v0.2.1"` -> `[0, 2, 1]`).
pub fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let cleaned = tag
        .trim()
        .strip_prefix('v')
        .or_else(|| tag.trim().strip_prefix('V'))
        .unwrap_or(tag.trim());
    let mut parts = cleaned.split('-').next()?.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// Returns `true` only when `latest` is strictly newer than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

/// Checks `url` for a newer release. Always returns `None` on placeholder URLs, 404, or errors.
pub async fn check_latest_release(url: &str, current_version: &str) -> Option<UpdateNotice> {
    if url.trim().is_empty() || url.contains("/OWNER/") {
        return None;
    }
    let client = reqwest::Client::builder()
        .redirect(Policy::none())
        .timeout(UPDATE_TIMEOUT)
        .user_agent(format!("tally/{current_version}"))
        .build()
        .ok()?;
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: ReleaseResponse = resp.json().await.ok()?;
    let tag = body.tag_name?;
    if !is_newer_version(current_version, &tag) {
        return None;
    }
    let release_url = body.html_url.unwrap_or_default();
    Some(UpdateNotice {
        current_version: current_version.to_string(),
        latest_version: tag,
        release_url,
    })
}

pub async fn check_default() -> Option<UpdateNotice> {
    check_latest_release(UPDATE_REPO_API_URL, env!("CARGO_PKG_VERSION")).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_tags_correctly() {
        assert_eq!(parse_semver("v0.2.1"), Some((0, 2, 1)));
        assert_eq!(parse_semver("1.0"), Some((1, 0, 0)));
        assert!(is_newer_version("0.0.1", "v0.0.2"));
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(!is_newer_version("0.0.1", "not-a-version"));
    }

    #[tokio::test]
    async fn placeholder_repo_fails_silently() {
        assert!(check_latest_release(
            "https://api.github.com/repos/OWNER/tally/releases/latest",
            "0.1.0"
        )
        .await
        .is_none());
    }
}
