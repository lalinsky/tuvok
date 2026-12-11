//! MusicBrainz web service client.
//!
//! Kept small on purpose, so it can later be replaced by a custom API on
//! acoustid.org.

use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

const BASE_URL: &str = "https://musicbrainz.org/ws/2";
/// MusicBrainz allows one request per second.
const REQUEST_INTERVAL: Duration = Duration::from_millis(1100);
/// Attempts per request when the server is busy.
const MAX_ATTEMPTS: u32 = 5;
const RELEASE_INCLUDES: &str = "recordings+artist-credits+labels+release-groups+media+isrcs";

pub struct Client {
    agent: ureq::Agent,
    last_request: Mutex<Option<Instant>>,
}

impl Client {
    pub fn new(agent: ureq::Agent) -> Self {
        Self {
            agent,
            last_request: Mutex::new(None),
        }
    }

    /// Waits until the next request is allowed.
    fn throttle(&self) {
        let mut last = self.last_request.lock().unwrap();
        if let Some(last) = *last {
            let elapsed = last.elapsed();
            if elapsed < REQUEST_INTERVAL {
                thread::sleep(REQUEST_INTERVAL - elapsed);
            }
        }
        *last = Some(Instant::now());
    }

    /// GETs a URL, retrying when the server is busy (503, 504). Waits as
    /// long as `Retry-After` asks, or backs off exponentially.
    fn get<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        let mut delay = Duration::from_secs(2);
        let mut attempt = 1;
        loop {
            self.throttle();
            let mut response = self
                .agent
                .get(url)
                .call()
                .with_context(|| format!("MusicBrainz request failed: {url}"))?;
            let status = response.status().as_u16();
            match status {
                200 => return response.body_mut().read_json().context("cannot parse MusicBrainz response"),
                503 | 504 if attempt < MAX_ATTEMPTS => {
                    let retry_after = response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .map(Duration::from_secs);
                    thread::sleep(retry_after.unwrap_or(delay).max(REQUEST_INTERVAL));
                    delay *= 2;
                    attempt += 1;
                }
                404 => bail!("not found on MusicBrainz: {url}"),
                _ => bail!("MusicBrainz request failed with HTTP {status}: {url}"),
            }
        }
    }

    pub fn release(&self, id: &str) -> Result<Release> {
        self.get(&format!("{BASE_URL}/release/{id}?inc={RELEASE_INCLUDES}&fmt=json"))
    }

    /// All releases of a release group, with their tracklists. MusicBrainz
    /// pages these by a limit on the total number of tracks.
    pub fn release_group_releases(&self, id: &str) -> Result<Vec<Release>> {
        let mut releases: Vec<Release> = Vec::new();
        for _ in 0..MAX_GROUP_PAGES {
            let page: BrowseReleases = self.get(&format!(
                "{BASE_URL}/release?release-group={id}&inc={RELEASE_INCLUDES}&limit=100&offset={}&fmt=json",
                releases.len()
            ))?;
            let done = page.releases.is_empty() || releases.len() + page.releases.len() >= page.release_count;
            releases.extend(page.releases);
            if done {
                break;
            }
        }
        Ok(releases)
    }
}

/// At most this many pages of a release group are fetched. Pages hold up to
/// 100 releases, but fewer for releases with many tracks; at 1 request per
/// second this keeps the wait bounded.
const MAX_GROUP_PAGES: usize = 10;

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct BrowseReleases {
    #[serde(default)]
    release_count: usize,
    #[serde(default)]
    releases: Vec<Release>,
}

/// What a MusicBrainz URL or MBID points to.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Release(String),
    ReleaseGroup(String),
}

/// Parses a MusicBrainz release or release group URL, or a bare MBID (taken
/// as a release).
pub fn parse_target(text: &str) -> Result<Target> {
    let text = text.trim().trim_end_matches('/');
    let id_after = |marker: &str| {
        text.rsplit_once(marker)
            .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or("").to_lowercase())
    };
    let target = if let Some(id) = id_after("/release-group/") {
        Target::ReleaseGroup(id)
    } else if let Some(id) = id_after("/release/") {
        Target::Release(id)
    } else {
        Target::Release(text.to_lowercase())
    };
    match &target {
        Target::Release(id) | Target::ReleaseGroup(id) if is_mbid(id) => Ok(target),
        _ => bail!("not a MusicBrainz release or release group: {text}"),
    }
}

/// Extracts a release MBID from an MBID or a MusicBrainz release URL.
pub fn parse_release_id(text: &str) -> Result<String> {
    match parse_target(text)? {
        Target::Release(id) => Ok(id),
        Target::ReleaseGroup(_) => bail!("not a MusicBrainz release: {text}"),
    }
}

pub fn is_mbid(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12]) && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_hexdigit()))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Release {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub disambiguation: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub barcode: Option<String>,
    #[serde(default)]
    pub asin: Option<String>,
    #[serde(default)]
    pub artist_credit: Vec<ArtistCredit>,
    #[serde(default)]
    pub label_info: Vec<LabelInfo>,
    pub release_group: ReleaseGroup,
    #[serde(default)]
    pub media: Vec<Medium>,
    #[serde(default)]
    pub text_representation: Option<TextRepresentation>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ArtistCredit {
    pub name: String,
    #[serde(default)]
    pub joinphrase: String,
    pub artist: Artist,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Artist {
    pub id: String,
    #[serde(default)]
    pub sort_name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct LabelInfo {
    #[serde(default)]
    pub catalog_number: Option<String>,
    #[serde(default)]
    pub label: Option<Label>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Label {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ReleaseGroup {
    pub id: String,
    #[serde(default)]
    pub primary_type: Option<String>,
    #[serde(default)]
    pub secondary_types: Vec<String>,
    #[serde(default)]
    pub first_release_date: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TextRepresentation {
    #[serde(default)]
    pub script: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Medium {
    pub position: u32,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub track_count: u32,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub pregap: Option<Track>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Track {
    pub id: String,
    pub position: u32,
    pub title: String,
    /// Milliseconds.
    #[serde(default)]
    pub length: Option<u64>,
    #[serde(default)]
    pub artist_credit: Vec<ArtistCredit>,
    pub recording: Recording,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Recording {
    pub id: String,
    #[serde(default)]
    pub isrcs: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_ids() {
        let id = "4f13c303-4f76-3991-88bd-13806a42edb2";
        assert_eq!(parse_release_id(id).unwrap(), id);
        assert_eq!(parse_release_id(&format!("https://musicbrainz.org/release/{id}")).unwrap(), id);
        assert_eq!(parse_release_id(&format!("https://musicbrainz.org/release/{id}/discids")).unwrap(), id);
        assert!(parse_release_id("https://musicbrainz.org/release-group/abc").is_err());
        assert!(parse_release_id("nope").is_err());
        assert_eq!(
            parse_target(&format!("https://musicbrainz.org/release-group/{id}")).unwrap(),
            Target::ReleaseGroup(id.into())
        );
        assert!(parse_release_id(&format!("https://musicbrainz.org/release-group/{id}")).is_err());
    }

    #[test]
    fn release_json() {
        let json = r#"{"id":"r","title":"T","release-group":{"id":"g"},"media":[{"position":1,"track-count":1,
            "tracks":[{"id":"t","position":1,"number":"1","title":"A","length":1000,
            "recording":{"id":"rec","title":"A"}}]}]}"#;
        let release: Release = serde_json::from_str(json).unwrap();
        assert_eq!(release.media[0].tracks[0].recording.id, "rec");
    }
}
