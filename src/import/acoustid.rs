//! Fingerprinting with `fpcalc` and lookups on AcoustID.

use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// tuvok's AcoustID application key.
const CLIENT_KEY: &str = "z1gCfU6jlG";
const LOOKUP_URL: &str = "https://api.acoustid.org/v2/lookup";
/// Fingerprints per lookup request.
const BATCH_SIZE: usize = 10;
/// AcoustID allows 3 requests per second.
const REQUEST_INTERVAL: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, Deserialize)]
pub struct Fingerprint {
    pub duration: f64,
    pub fingerprint: String,
}

/// Runs `fpcalc` on a file.
pub fn fingerprint(path: &Path) -> Result<Fingerprint> {
    let output = Command::new("fpcalc")
        .arg("-json")
        .arg(path)
        .output()
        .context("cannot run fpcalc (is Chromaprint installed?)")?;
    if !output.status.success() {
        bail!("fpcalc failed: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    serde_json::from_slice(&output.stdout).context("cannot parse fpcalc output")
}

#[derive(Debug, Clone, Deserialize)]
pub struct Recording {
    pub id: String,
    #[serde(default)]
    pub releases: Vec<Release>,
    /// How many submissions link the fingerprint to the recording.
    #[serde(default)]
    pub sources: u32,
}

impl Match {
    /// The most submissions any recording of this AcoustID track has.
    pub fn best_sources(&self) -> u32 {
        self.recordings.iter().map(|r| r.sources).max().unwrap_or(0)
    }
}

/// A release as AcoustID describes it: enough to list it before fetching
/// it from MusicBrainz.
#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub artists: Vec<Artist>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub date: Option<Date>,
    #[serde(default)]
    pub track_count: Option<u32>,
    #[serde(default)]
    pub mediums: Vec<Medium>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Artist {
    pub name: String,
    #[serde(default)]
    pub joinphrase: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Date {
    pub year: Option<u32>,
    pub month: Option<u32>,
    pub day: Option<u32>,
}

impl Date {
    /// "1994-07-04", "1994-07" or "1994".
    pub fn to_iso(&self) -> String {
        match (self.year, self.month, self.day) {
            (Some(y), Some(m), Some(d)) => format!("{y:04}-{m:02}-{d:02}"),
            (Some(y), Some(m), None) => format!("{y:04}-{m:02}"),
            (Some(y), ..) => format!("{y:04}"),
            _ => String::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Medium {
    #[serde(default)]
    pub format: Option<String>,
}

/// One AcoustID match for a fingerprint.
#[derive(Debug, Clone, Deserialize)]
pub struct Match {
    pub score: f64,
    #[serde(default)]
    pub recordings: Vec<Recording>,
}

#[derive(Deserialize)]
struct Response {
    status: String,
    #[serde(default)]
    error: Option<ErrorInfo>,
    #[serde(default)]
    fingerprints: Vec<FingerprintResults>,
}

#[derive(Deserialize)]
struct ErrorInfo {
    message: String,
}

#[derive(Deserialize)]
struct FingerprintResults {
    index: usize,
    #[serde(default)]
    results: Vec<Match>,
}

/// Looks up fingerprints, returning the matches for each one in order.
/// `progress` is called with the number of fingerprints looked up so far.
/// The application key, and the user's key if there is one, are sent as
/// headers rather than parameters.
pub fn lookup(
    agent: &ureq::Agent,
    user_key: Option<&str>,
    fingerprints: &[Fingerprint],
    mut progress: impl FnMut(usize),
) -> Result<Vec<Vec<Match>>> {
    let mut matches = vec![Vec::new(); fingerprints.len()];
    for (batch, chunk) in fingerprints.chunks(BATCH_SIZE).enumerate() {
        if batch > 0 {
            thread::sleep(REQUEST_INTERVAL);
        }
        let mut form: Vec<(String, String)> = vec![
            ("meta".into(), "recordings releases tracks sources".into()),
            ("format".into(), "json".into()),
            ("batch".into(), "1".into()),
        ];
        for (i, fp) in chunk.iter().enumerate() {
            form.push((format!("duration.{i}"), (fp.duration.round() as u64).to_string()));
            form.push((format!("fingerprint.{i}"), fp.fingerprint.clone()));
        }
        // Errors come with a JSON body explaining them, also for HTTP 4xx.
        let mut request = agent.post(LOOKUP_URL).header("Acoustid-App-Key", CLIENT_KEY);
        if let Some(key) = user_key {
            request = request.header("Acoustid-User-Key", key);
        }
        let mut http = request
            .send_form(form.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .context("AcoustID lookup failed")?;
        let code = http.status().as_u16();
        let response: Response = http
            .body_mut()
            .read_json()
            .with_context(|| format!("AcoustID lookup failed with HTTP {code}"))?;
        if response.status != "ok" {
            let message = response.error.map_or_else(|| "unknown error".into(), |e| e.message);
            bail!("AcoustID lookup failed: {message}");
        }
        let offset = batch * BATCH_SIZE;
        for result in response.fingerprints {
            if let Some(slot) = matches.get_mut(offset + result.index) {
                *slot = result.results;
            }
        }
        progress((offset + chunk.len()).min(fingerprints.len()));
    }
    Ok(matches)
}

