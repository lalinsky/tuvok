//! Import mode: match an album against MusicBrainz and tag it.
//!
//! This first version treats all input files as one album: it fingerprints
//! the files, looks them up on AcoustID, picks the best release among the
//! candidates by matching files to tracks, and opens the editor with the
//! MusicBrainz tags as pending changes. Files are not moved yet.

mod acoustid;
mod matching;
mod mbtags;
mod musicbrainz;

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Result, bail};

use crate::edit::{
    self, AlbumInfo, AlbumSource, AlbumUpdate, CandidateRow, FileEntry, FileUpdate, MatchSignal, MatchValue, MissingTrack,
    TrackChoice, TrackLabel,
};
use crate::config::Config;
use crate::metadata::Metadata;
use matching::{Assignment, FileInfo, TrackInfo};
use musicbrainz::Release;

/// How many of the best-ranked candidate releases are fetched and scored.
const MAX_CANDIDATES: usize = 5;
/// AcoustID matches below this score are ignored.
const MIN_ACOUSTID_SCORE: f64 = 0.5;

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        // Status codes are checked by the callers, which read error bodies.
        .http_status_as_error(false)
        .user_agent(concat!(
            "tuvok/",
            env!("CARGO_PKG_VERSION"),
            " ( https://github.com/lalinsky/tuvok )"
        ))
        .build()
        .into()
}

fn progress(text: &str) {
    eprint!("\r\x1b[K{text}");
    let _ = std::io::stderr().flush();
}

/// Fingerprints the files in parallel. Returns the fingerprints and the
/// errors for files fpcalc couldn't read.
fn fingerprint_all(files: &[FileEntry]) -> (Vec<Option<acoustid::Fingerprint>>, Vec<String>) {
    let errors = std::sync::Mutex::new(Vec::new());
    let done = AtomicUsize::new(0);
    let next = AtomicUsize::new(0);
    let workers = thread::available_parallelism().map_or(4, |n| n.get()).min(files.len().max(1));
    let mut results: Vec<Option<acoustid::Fingerprint>> = vec![None; files.len()];
    let slots: Vec<std::sync::Mutex<&mut Option<acoustid::Fingerprint>>> =
        results.iter_mut().map(std::sync::Mutex::new).collect();
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(file) = files.get(i) else { break };
                    match acoustid::fingerprint(&file.path) {
                        Ok(fp) => **slots[i].lock().unwrap() = Some(fp),
                        Err(err) => errors.lock().unwrap().push(format!("{}: {err:#}", file.display)),
                    }
                    let n = done.fetch_add(1, Ordering::SeqCst) + 1;
                    progress(&format!("Fingerprinting {n}/{}", files.len()));
                }
            });
        }
    });
    drop(slots);
    (results, errors.into_inner().unwrap())
}

/// The duration of a file from its audio properties, when fpcalc failed.
fn file_duration(path: &std::path::Path) -> Option<f64> {
    use lofty::file::AudioFile;
    let file = lofty::read_from_path(path).ok()?;
    let duration = file.properties().duration().as_secs_f64();
    (duration > 0.0).then_some(duration)
}

fn signal_name(kind: matching::SignalKind) -> &'static str {
    match kind {
        matching::SignalKind::Fingerprint => "fingerprint",
        matching::SignalKind::Length => "length",
        matching::SignalKind::Number => "#",
        matching::SignalKind::Title => "title",
        matching::SignalKind::RecordingId => "recording ID",
    }
}

/// "Artist – Title (disambiguation)".
fn artist_title(release: &Release) -> String {
    let artist: String = release
        .artist_credit
        .iter()
        .map(|c| format!("{}{}", c.name, c.joinphrase))
        .collect();
    with_disambiguation(format!("{artist} – {}", release.title), release.disambiguation.as_deref())
}

fn with_disambiguation(text: String, disambiguation: Option<&str>) -> String {
    match disambiguation.filter(|d| !d.is_empty()) {
        Some(d) => format!("{text} ({d})"),
        None => text,
    }
}

/// Medium formats like Picard shows them: "2×CD + DVD".
fn media_summary<'a>(formats: impl Iterator<Item = Option<&'a str>>) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for format in formats {
        let format = format.unwrap_or("(unknown)");
        match counts.iter_mut().find(|(f, _)| *f == format) {
            Some((_, count)) => *count += 1,
            None => counts.push((format, 1)),
        }
    }
    let parts: Vec<String> = counts
        .into_iter()
        .map(|(f, n)| if n > 1 { format!("{n}×{f}") } else { f.to_string() })
        .collect();
    parts.join(" + ")
}

/// The first label and catalog number, e.g. "XL Recordings XLCD 114".
fn label_summary(release: &Release) -> String {
    let Some(info) = release.label_info.first() else {
        return String::new();
    };
    [info.label.as_ref().map(|l| l.name.clone()), info.catalog_number.clone()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

/// One line describing a release, for the header and the candidate list.
fn release_summary(release: &Release) -> String {
    let mut parts = vec![artist_title(release)];
    for value in [&release.date, &release.country] {
        if let Some(v) = value.as_deref().filter(|v| !v.is_empty()) {
            parts.push(v.to_string());
        }
    }
    let media = media_summary(release.media.iter().map(|m| m.format.as_deref()));
    if !media.is_empty() {
        parts.push(media);
    }
    let label = label_summary(release);
    if !label.is_empty() {
        parts.push(label);
    }
    parts.join(" · ")
}

/// Imports an album. Without `lookup`, the files aren't fingerprinted or
/// looked up on AcoustID: the release is the given one, or one named in
/// the files' tags, or the user is asked for it. Files are matched to its
/// tracks by their tags and lengths.
pub fn run(config: &Config, paths: &[PathBuf], release: Option<&str>, lookup: bool) -> Result<()> {
    let forced_release = release.map(musicbrainz::parse_release_id).transpose()?;

    if lookup && Command::new("fpcalc").arg("-version").output().is_err() {
        bail!(
            "cannot run fpcalc; install Chromaprint (e.g. the libchromaprint-tools package, \
             or with tuvok's install.sh), or import with --no-scan"
        );
    }

    // Fields tuvok doesn't know are removed by default, so a file whose
    // tags can't all be read is still imported, losing what can't be.
    // Keeping unknown fields means keeping everything, so such a file is
    // skipped then.
    let keep_unknown = config.tags.keep_unknown;
    let (mut entries, errors) = edit::load_files(paths, !keep_unknown);
    for error in &errors {
        eprintln!("skipped {error}");
    }
    if entries.is_empty() {
        bail!("no files could be loaded");
    }

    let (fingerprints, mut warnings) = if lookup {
        fingerprint_all(&entries)
    } else {
        (vec![None; entries.len()], Vec::new())
    };
    for warning in &warnings {
        eprintln!("\r\x1b[K{warning}");
    }
    let agent = agent();

    // Look up the fingerprints we have.
    let known: Vec<usize> = (0..entries.len()).filter(|&i| fingerprints[i].is_some()).collect();
    // `None` for files that weren't looked up.
    let mut matches: Vec<Option<Vec<acoustid::Match>>> = vec![None; entries.len()];
    let fps: Vec<acoustid::Fingerprint> = known.iter().filter_map(|&i| fingerprints[i].clone()).collect();
    // Why there's no release to start with, if there isn't; the user is
    // then asked for one.
    let mut no_release = None;
    if lookup {
        match acoustid::lookup(&agent, config.acoustid.user_key.as_deref(), &fps, |n| progress(&format!("Looking up {n}/{}", fps.len()))) {
            Ok(results) => {
                for (&i, mut result) in known.iter().zip(results) {
                    result.retain(|m| m.score >= MIN_ACOUSTID_SCORE);
                    matches[i] = Some(result);
                }
            }
            // With a given release, fingerprints are only extra evidence.
            Err(err) if forced_release.is_some() => {
                eprintln!("\r\x1b[K{err:#}");
                warnings.push(format!("{err:#}"));
            }
            Err(err) => {
                eprintln!("\r\x1b[K{err:#}");
                warnings.push(format!("{err:#}"));
                no_release = Some(format!("{err:#}."));
            }
        }
    }

    let infos: Vec<FileInfo> = entries
        .iter()
        .zip(&fingerprints)
        .zip(&matches)
        .map(|((entry, fp), m)| {
            let stem = entry.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let duration = if fp.is_none() { file_duration(&entry.path) } else { None };
            FileInfo::new(entry.original.clone(), stem, fp.as_ref(), duration, m.as_deref())
        })
        .collect();

    // Candidates: the given release first, then what the tags and
    // AcoustID name.
    let found: Vec<Vec<acoustid::Match>> = matches.iter().map(|m| m.clone().unwrap_or_default()).collect();
    let mut ids = matching::candidate_releases(&infos, &found);
    if let Some(id) = &forced_release {
        ids.retain(|c| c != id);
        ids.insert(0, id.clone());
    }
    if ids.is_empty() && no_release.is_none() {
        no_release = Some(if lookup {
            "AcoustID found no releases for these files.".into()
        } else {
            "The files weren't scanned (--no-scan), and their tags name no release.".into()
        });
    }
    let summaries = acoustid_releases(&found);
    let mut source = ImportSource {
        client: musicbrainz::Client::new(agent),
        originals: entries.iter().map(|e| e.original.clone()).collect(),
        keep_unknown,
        infos,
        candidates: ids
            .into_iter()
            .map(|id| Candidate {
                summary: summaries.get(&id).cloned(),
                id,
                fetched: None,
                error: None,
            })
            .collect(),
        current: None,
        warnings,
    };

    // Fetch the best candidates and score each by matching files to tracks.
    // A candidate that can't be fetched is replaced by the next one. Others
    // are fetched when chosen in the release picker.
    // When the AcoustID lookup failed, releases from the files' tags are
    // only suggested.
    let limit = match (forced_release.is_some(), no_release.is_some()) {
        (true, _) => 1,
        (false, false) => MAX_CANDIDATES,
        (false, true) => 0,
    };
    let mut fetched = 0;
    for i in 0..source.candidates.len().min(2 * MAX_CANDIDATES) {
        if fetched == limit {
            break;
        }
        progress(&format!("Fetching release {}", i + 1));
        match source.fetch(i) {
            Ok(()) => fetched += 1,
            Err(err) if forced_release.is_some() => return Err(err),
            Err(err) => {
                eprintln!("\r\x1b[K{err:#}");
                source.warnings.push(format!("{err:#}"));
            }
        }
    }
    progress("");
    let mut scored: Vec<(usize, &Scored)> = source
        .candidates
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.fetched.as_ref().map(|s| (i, s)))
        .collect();
    scored.sort_by(|a, b| b.1.assignment.score.total_cmp(&a.1.assignment.score));
    for (_, s) in &scored {
        let barcode = s.release.barcode.as_deref().filter(|b| !b.is_empty()).unwrap_or("no barcode");
        eprintln!(
            "{:7.1}  {} · {barcode}  ({}/{} tracks)",
            s.assignment.score,
            release_summary(&s.release),
            s.tracks.len() - s.assignment.missing.len(),
            s.tracks.len()
        );
    }
    let update = match scored.first() {
        Some(&(best, _)) => source.select(best)?,
        // The user is asked for the release.
        None => {
            no_release.get_or_insert_with(|| "None of the candidate releases could be fetched from MusicBrainz.".into());
            source.no_release()
        }
    };
    for entry in &mut entries {
        if let Some(file) = update.files.iter().find(|f| f.source == entry.source) {
            entry.base = file.base.clone();
            entry.metadata = file.base.clone();
            entry.track = file.track.clone();
            entry.closest = file.closest.clone();
        }
    }
    edit::sort_by_track(&mut entries);
    edit::run_album(entries, Some(update.album), Some(Box::new(source)), config.file_naming(), errors.len(), no_release)
}

/// Removes what an import doesn't keep: fields with only empty values, and
/// unless `keep_unknown`, fields tuvok doesn't interpret (other taggers'
/// leftovers like `ALBUM_ARTIST` or `TRACKC`). `u` in the editor keeps them.
fn remove_unwanted(metadata: &mut Metadata, keep_unknown: bool) {
    let unwanted: Vec<String> = metadata
        .iter()
        .filter(|(name, values)| {
            (!keep_unknown && !crate::tags::is_native(name)) || values.iter().all(|v| v.is_empty())
        })
        .map(|(name, _)| name.to_string())
        .collect();
    for name in unwanted {
        metadata.remove(&name);
    }
}

/// AcoustID's description of each release it found, by ID.
fn acoustid_releases(matches: &[Vec<acoustid::Match>]) -> HashMap<String, acoustid::Release> {
    let mut releases = HashMap::new();
    for m in matches.iter().flatten() {
        for recording in &m.recordings {
            for release in &recording.releases {
                releases.entry(release.id.clone()).or_insert_with(|| release.clone());
            }
        }
    }
    releases
}

/// The files matched to a release's tracks, and how well the release fits.
fn automatic_assignment(infos: &[FileInfo], tracks: &[TrackInfo], release_id: &str) -> Assignment {
    let mut assignment = matching::assign(infos, tracks);
    assignment.score += matching::existing_release_score(infos, release_id);
    assignment
}

/// A release fetched from MusicBrainz and matched against the files.
struct Scored {
    release: Release,
    tracks: Vec<TrackInfo>,
    /// Whether the tracks are on more than one disc, as matching sees it.
    multi_disc: bool,
    assignment: Assignment,
}

struct Candidate {
    id: String,
    /// What AcoustID says about the release, shown until it's fetched.
    summary: Option<acoustid::Release>,
    fetched: Option<Scored>,
    /// Why fetching failed.
    error: Option<String>,
}

/// The candidate releases for the album, for the release picker.
struct ImportSource {
    client: musicbrainz::Client,
    /// The files' tags as loaded.
    originals: Vec<Metadata>,
    /// Whether fields tuvok doesn't know are kept.
    keep_unknown: bool,
    infos: Vec<FileInfo>,
    candidates: Vec<Candidate>,
    /// The release in use; `None` until one is chosen, when import found
    /// none to start with.
    current: Option<usize>,
    warnings: Vec<String>,
}

impl ImportSource {
    fn score(&self, release: Release) -> Scored {
        let tracks = matching::tracks(&release);
        let multi_disc = matching::is_multi_disc(&tracks);
        let assignment = automatic_assignment(&self.infos, &tracks, &release.id);
        Scored { release, tracks, multi_disc, assignment }
    }

    /// Fetches and scores a candidate, unless that's done already.
    fn fetch(&mut self, index: usize) -> Result<()> {
        if self.candidates[index].fetched.is_some() {
            return Ok(());
        }
        match self.client.release(&self.candidates[index].id) {
            Ok(release) => {
                let scored = self.score(release);
                let candidate = &mut self.candidates[index];
                candidate.fetched = Some(scored);
                candidate.error = None;
                Ok(())
            }
            Err(err) => {
                self.candidates[index].error = Some(format!("{err:#}"));
                Err(err)
            }
        }
    }

    /// Adds a fetched release, or fills in a candidate that wasn't fetched.
    fn insert(&mut self, release: Release) -> usize {
        if let Some(i) = self.candidates.iter().position(|c| c.id == release.id) {
            if self.candidates[i].fetched.is_none() {
                self.candidates[i].fetched = Some(self.score(release));
                self.candidates[i].error = None;
            }
            return i;
        }
        let scored = self.score(release);
        self.candidates.push(Candidate {
            id: scored.release.id.clone(),
            summary: None,
            fetched: Some(scored),
            error: None,
        });
        self.candidates.len() - 1
    }

    /// A track as shown for a file: its number and title, and the
    /// evidence for the file being it. Also returns the pair score.
    fn label(&self, file: usize, track: &TrackInfo, multi_disc: bool) -> (TrackLabel, f64) {
        let info = &self.infos[file];
        let signals = matching::pair_signals(info, track, multi_disc);
        let score: f64 = signals.iter().map(|s| s.score).sum();
        let signals = signals
            .into_iter()
            .map(|s| MatchSignal {
                name: signal_name(s.kind).to_string(),
                value: match s.kind {
                    matching::SignalKind::Fingerprint | matching::SignalKind::RecordingId => MatchValue::Note(s.file),
                    matching::SignalKind::Length => MatchValue::Length {
                        track: track.length,
                        file: info.duration,
                    },
                    matching::SignalKind::Number | matching::SignalKind::Title => {
                        MatchValue::Text { track: s.track, file: s.file }
                    }
                },
                score: s.score,
            })
            .collect();
        let label = TrackLabel {
            disc: track.disc,
            position: track.position,
            title: track.title.clone(),
            quality: matching::quality(score),
            signals,
        };
        (label, score)
    }

    /// Before a release is chosen: the files as they are, matched to
    /// nothing.
    fn no_release(&self) -> AlbumUpdate {
        let files = (0..self.originals.len())
            .map(|i| FileUpdate { source: i, base: self.originals[i].clone(), track: None, closest: None })
            .collect();
        let album = AlbumInfo { warnings: self.warnings.clone(), ..Default::default() };
        AlbumUpdate { album, files }
    }

    /// The tags and track of each file, and the album, for a fetched candidate.
    fn update(&self, index: usize) -> AlbumUpdate {
        let Scored { release, tracks, multi_disc, assignment } =
            self.candidates[index].fetched.as_ref().expect("candidate is fetched");
        let multi_disc = *multi_disc;
        let mut files = Vec::new();
        for (i, matched) in assignment.files.iter().enumerate() {
            let mut base = self.originals[i].clone();
            let mut track_label = None;
            let mut closest = None;
            if let Some((t, _)) = *matched {
                let track = &tracks[t];
                let medium = &release.media[track.medium];
                let tags = mbtags::track_metadata(release, medium, &medium.tracks[track.track]);
                mbtags::apply(&mut base, &tags);
                remove_unwanted(&mut base, self.keep_unknown);
                track_label = Some(self.label(i, track, multi_disc).0);
            } else {
                // Why no track fit: the evidence for the best one.
                closest = tracks
                    .iter()
                    .map(|t| self.label(i, t, multi_disc))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(label, _)| label);
            }
            files.push(FileUpdate {
                source: i,
                base,
                track: track_label,
                closest,
            });
        }
        let album = AlbumInfo {
            title: release_summary(release),
            url: format!("https://musicbrainz.org/release/{}", release.id),
            missing: assignment
                .missing
                .iter()
                .map(|&t| MissingTrack {
                    disc: tracks[t].disc,
                    position: tracks[t].position,
                    title: tracks[t].title.clone(),
                })
                .collect(),
            multi_disc,
            release_comment: release.disambiguation.clone().unwrap_or_default(),
            warnings: self.warnings.clone(),
        };
        AlbumUpdate { album, files }
    }

    fn row(&self, index: usize) -> CandidateRow {
        let candidate = &self.candidates[index];
        let mut row = CandidateRow {
            index,
            error: candidate.error.clone(),
            ..Default::default()
        };
        if let Some(Scored { release, tracks, assignment, .. }) = &candidate.fetched {
            let diffs: Vec<f64> = assignment
                .files
                .iter()
                .zip(&self.infos)
                .filter_map(|(m, info)| Some((tracks[m.as_ref()?.0].length? - info.duration?).abs()))
                .collect();
            row.score = Some(assignment.score);
            row.date = release.date.clone().unwrap_or_default();
            row.country = release.country.clone().unwrap_or_default();
            row.format = media_summary(release.media.iter().map(|m| m.format.as_deref()));
            row.label = label_summary(release);
            row.barcode = release.barcode.clone().unwrap_or_default();
            row.tracks = format!("{}/{}", tracks.len() - assignment.missing.len(), tracks.len());
            row.length_diff = (!diffs.is_empty()).then(|| diffs.iter().sum::<f64>() / diffs.len() as f64);
            row.title = artist_title(release);
        } else if let Some(summary) = &candidate.summary {
            let artist: String = summary
                .artists
                .iter()
                .map(|a| format!("{}{}", a.name, a.joinphrase.as_deref().unwrap_or("")))
                .collect();
            row.date = summary.date.as_ref().map(|d| d.to_iso()).unwrap_or_default();
            row.country = summary.country.clone().unwrap_or_default();
            row.format = media_summary(summary.mediums.iter().map(|m| m.format.as_deref()));
            row.tracks = summary.track_count.map(|n| n.to_string()).unwrap_or_default();
            row.title = format!("{artist} – {}", summary.title.as_deref().unwrap_or("?"));
        } else {
            row.title = candidate.id.clone();
        }
        row
    }
}

impl AlbumSource for ImportSource {
    /// Fetched releases by score, then the rest in AcoustID's order.
    fn candidates(&self) -> Vec<CandidateRow> {
        let mut rows: Vec<CandidateRow> = (0..self.candidates.len()).map(|i| self.row(i)).collect();
        rows.sort_by(|a, b| match (a.score, b.score) {
            (Some(x), Some(y)) => y.total_cmp(&x),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
        rows
    }

    fn current(&self) -> Option<usize> {
        self.current
    }

    fn select(&mut self, index: usize) -> Result<AlbumUpdate> {
        self.fetch(index)?;
        self.current = Some(index);
        Ok(self.update(index))
    }

    fn track_choices(&self, file: usize) -> Vec<TrackChoice> {
        let Some(Scored { tracks, multi_disc, assignment, .. }) =
            self.current.and_then(|c| self.candidates[c].fetched.as_ref())
        else {
            return Vec::new();
        };
        tracks
            .iter()
            .enumerate()
            .map(|(t, track)| {
                let (label, score) = self.label(file, track, *multi_disc);
                TrackChoice {
                    index: t,
                    label,
                    length: track.length,
                    file: assignment.files.iter().position(|m| m.is_some_and(|(j, _)| j == t)),
                    score,
                }
            })
            .collect()
    }

    fn assign(&mut self, file: usize, track: Option<usize>) -> AlbumUpdate {
        let Some(current) = self.current else { return self.no_release() };
        let infos = &self.infos;
        if let Some(Scored { tracks, multi_disc, assignment, .. }) = &mut self.candidates[current].fetched {
            let score = |f: usize, t: usize| matching::pair_score(&infos[f], &tracks[t], *multi_disc);
            assignment.set(file, track, tracks.len(), score);
        }
        self.update(current)
    }

    fn rematch(&mut self) -> AlbumUpdate {
        let Some(current) = self.current else { return self.no_release() };
        let infos = &self.infos;
        if let Some(scored) = &mut self.candidates[current].fetched {
            scored.assignment = automatic_assignment(infos, &scored.tracks, &scored.release.id);
        }
        self.update(current)
    }

    fn add(&mut self, text: &str) -> Result<Option<usize>> {
        match musicbrainz::parse_target(text)? {
            musicbrainz::Target::Release(id) => {
                if let Some(i) = self.candidates.iter().position(|c| c.id == id) {
                    return Ok(Some(i));
                }
                let release = self.client.release(&id)?;
                Ok(Some(self.insert(release)))
            }
            musicbrainz::Target::ReleaseGroup(id) => {
                let releases = self.client.release_group_releases(&id)?;
                if releases.is_empty() {
                    bail!("the release group has no releases");
                }
                for release in releases {
                    self.insert(release);
                }
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_unwanted_keeps_unknown_fields_if_asked() {
        let mut metadata = Metadata::new();
        metadata.set("title", vec!["Title".into()]);
        metadata.set("album", vec!["".into()]);
        metadata.set("album_artist", vec!["Artist".into()]);
        metadata.set("trackc", vec!["".into()]);

        let mut kept = metadata.clone();
        remove_unwanted(&mut kept, true);
        assert_eq!(kept.iter().map(|(name, _)| name).collect::<Vec<_>>(), ["title", "album_artist"]);

        remove_unwanted(&mut metadata, false);
        assert_eq!(metadata.iter().map(|(name, _)| name).collect::<Vec<_>>(), ["title"]);
    }
}
