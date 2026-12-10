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

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Result, bail};

use crate::edit::{self, AlbumInfo, FileEntry, MatchSignal, MissingTrack, TrackLabel};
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

/// One line describing a release, for the header and the candidate list.
fn release_summary(release: &Release) -> String {
    let artist: String = release
        .artist_credit
        .iter()
        .map(|c| format!("{}{}", c.name, c.joinphrase))
        .collect();
    let mut parts = vec![format!("{artist} – {}", release.title)];
    for value in [&release.date, &release.country] {
        if let Some(v) = value.as_deref().filter(|v| !v.is_empty()) {
            parts.push(v.to_string());
        }
    }
    // Like Picard: "2×CD + DVD".
    let mut formats: Vec<(String, usize)> = Vec::new();
    for medium in &release.media {
        let format = medium.format.clone().unwrap_or_else(|| "(unknown)".into());
        match formats.iter_mut().find(|(f, _)| *f == format) {
            Some((_, count)) => *count += 1,
            None => formats.push((format, 1)),
        }
    }
    if !formats.is_empty() {
        let text: Vec<String> = formats
            .into_iter()
            .map(|(f, n)| if n > 1 { format!("{n}×{f}") } else { f })
            .collect();
        parts.push(text.join(" + "));
    }
    if let Some(info) = release.label_info.first() {
        let label = [
            info.label.as_ref().map(|l| l.name.clone()),
            info.catalog_number.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        if !label.is_empty() {
            parts.push(label);
        }
    }
    parts.join(" · ")
}

pub fn run(paths: &[PathBuf], release: Option<&str>) -> Result<()> {
    let forced_release = release.map(musicbrainz::parse_release_id).transpose()?;

    if Command::new("fpcalc").arg("-version").output().is_err() {
        bail!("cannot run fpcalc; install Chromaprint (e.g. the libchromaprint-tools package)");
    }

    let (mut entries, errors) = edit::load_files(paths);
    for error in &errors {
        eprintln!("skipped {error}");
    }
    if entries.is_empty() {
        bail!("no files could be loaded");
    }

    let (fingerprints, mut warnings) = fingerprint_all(&entries);
    for warning in &warnings {
        eprintln!("\r\x1b[K{warning}");
    }
    let agent = agent();

    // Look up the fingerprints we have.
    let known: Vec<usize> = (0..entries.len()).filter(|&i| fingerprints[i].is_some()).collect();
    // `None` for files that weren't looked up.
    let mut matches: Vec<Option<Vec<acoustid::Match>>> = vec![None; entries.len()];
    let fps: Vec<acoustid::Fingerprint> = known.iter().filter_map(|&i| fingerprints[i].clone()).collect();
    match acoustid::lookup(&agent, &fps, |n| progress(&format!("Looking up {n}/{}", fps.len()))) {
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
            progress("");
            return Err(err);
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

    let candidates = match &forced_release {
        Some(id) => vec![id.clone()],
        None => {
            let found: Vec<Vec<acoustid::Match>> = matches.iter().map(|m| m.clone().unwrap_or_default()).collect();
            matching::candidate_releases(&infos, &found)
        }
    };
    if candidates.is_empty() {
        progress("");
        bail!(
            "AcoustID found no releases for these files. \
             Pass a MusicBrainz release with --release <URL or MBID>."
        );
    }

    // Fetch the best candidates and score each by matching files to tracks.
    // A candidate that can't be fetched is replaced by the next one.
    let client = musicbrainz::Client::new(agent);
    let mut scored: Vec<(Release, Vec<TrackInfo>, Assignment)> = Vec::new();
    for (n, id) in candidates.iter().take(2 * MAX_CANDIDATES).enumerate() {
        if scored.len() == MAX_CANDIDATES {
            break;
        }
        progress(&format!("Fetching release {}", n + 1));
        match client.release(id) {
            Ok(release) => {
                let tracks = matching::tracks(&release);
                let mut assignment = matching::assign(&infos, &tracks);
                assignment.score += matching::existing_release_score(&infos, &release.id);
                scored.push((release, tracks, assignment));
            }
            Err(err) if forced_release.is_some() => return Err(err),
            Err(err) => {
                eprintln!("\r\x1b[K{err:#}");
                warnings.push(format!("{err:#}"));
            }
        }
    }
    progress("");
    scored.sort_by(|a, b| b.2.score.total_cmp(&a.2.score));
    for (release, tracks, assignment) in &scored {
        let barcode = release.barcode.as_deref().filter(|b| !b.is_empty()).unwrap_or("no barcode");
        eprintln!(
            "{:7.1}  {} · {barcode}  ({}/{} tracks)",
            assignment.score,
            release_summary(release),
            tracks.len() - assignment.missing.len(),
            tracks.len()
        );
    }
    let Some((release, tracks, assignment)) = scored.into_iter().next() else {
        bail!("could not fetch any candidate release from MusicBrainz");
    };

    // Apply the release's tags to the matched files.
    let multi_disc = release.media.len() > 1;
    for ((entry, matched), info) in entries.iter_mut().zip(&assignment.files).zip(&infos) {
        let Some((t, score)) = *matched else { continue };
        let track = &tracks[t];
        let signals = matching::pair_signals(info, track, multi_disc)
            .into_iter()
            .map(|s| MatchSignal {
                name: signal_name(s.kind).to_string(),
                track: s.track,
                file: s.file,
                score: s.score,
            })
            .collect();
        let medium = &release.media[track.medium];
        let tags = mbtags::track_metadata(&release, medium, &medium.tracks[track.track]);
        mbtags::apply(&mut entry.metadata, &tags);
        entry.track = Some(TrackLabel {
            disc: track.disc,
            position: track.position,
            title: track.title.clone(),
            quality: matching::quality(score),
            signals,
        });
    }
    entries.sort_by_key(|e| match &e.track {
        Some(t) => (0, t.disc, t.position),
        None => (1, 0, 0),
    });

    let album = AlbumInfo {
        title: release_summary(&release),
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
        warnings,
    };
    edit::run_album(entries, Some(album), errors.len())
}
