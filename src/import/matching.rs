//! Matching files to the tracks of a release, and ranking releases.
//!
//! Each (file, track) pair gets a score that adds up evidence from the
//! fingerprint, duration, track number and title, roughly as log-likelihoods:
//! positive means "probably this track", negative "probably not". Files are
//! then assigned to tracks one-to-one for the whole release at once, so the
//! best total wins rather than each file's best guess. Pairs scoring 0 or
//! less are left unmatched.

use std::collections::HashMap;

use pathfinding::kuhn_munkres::kuhn_munkres;
use pathfinding::matrix::Matrix;

use crate::metadata::Metadata;

use super::acoustid;
use super::musicbrainz::Release;

/// What we know about a file.
#[derive(Debug, Clone, Default)]
pub struct FileInfo {
    /// Duration in seconds, from fpcalc.
    pub duration: Option<f64>,
    pub tags: Metadata,
    /// File name without extension.
    pub stem: String,
    /// Whether fpcalc could fingerprint the file.
    pub fingerprinted: bool,
    /// Whether the fingerprint was looked up on AcoustID.
    pub looked_up: bool,
    /// Recordings AcoustID links the fingerprint to.
    pub recordings: Vec<Linked>,
}

/// A recording AcoustID links a fingerprint to, through one of the
/// AcoustID tracks it matches.
#[derive(Debug, Clone, PartialEq)]
pub struct Linked {
    pub id: String,
    /// How well the fingerprint matches the AcoustID track, 0 to 1.
    pub score: f64,
    /// How many submissions link the track to the recording.
    pub sources: u32,
    /// The most submissions any recording of the track has.
    pub best_sources: u32,
}

impl Linked {
    /// How much AcoustID supports the file being the recording, 0 to 1:
    /// the match score, less for a link with fewer submissions than the
    /// track's best one. AcoustID is crowd-sourced, and a link made by a
    /// few submissions against hundreds may be a mistake, or a less
    /// common edition. The square root keeps two well-supported links,
    /// like an album and a single version, both counting.
    pub fn support(&self) -> f64 {
        // With so few submissions, the counts tell nothing.
        const MIN_SOURCES: u32 = 10;
        if self.best_sources < MIN_SOURCES {
            return self.score;
        }
        self.score * (f64::from(self.sources) / f64::from(self.best_sources)).sqrt()
    }
}

impl FileInfo {
    /// `duration` is used when there's no fingerprint.
    pub fn new(
        tags: Metadata,
        stem: String,
        fingerprint: Option<&acoustid::Fingerprint>,
        duration: Option<f64>,
        matches: Option<&[acoustid::Match]>,
    ) -> Self {
        // A recording linked through several AcoustID tracks keeps its
        // best-supported link.
        let mut recordings: Vec<Linked> = Vec::new();
        for m in matches.unwrap_or_default() {
            for recording in &m.recordings {
                let link = Linked {
                    id: recording.id.clone(),
                    score: m.score,
                    sources: recording.sources,
                    best_sources: m.best_sources(),
                };
                match recordings.iter_mut().find(|l| l.id == link.id) {
                    Some(l) if link.support() > l.support() => *l = link,
                    Some(_) => {}
                    None => recordings.push(link),
                }
            }
        }
        Self {
            duration: fingerprint.map(|f| f.duration).or(duration),
            tags,
            stem,
            fingerprinted: fingerprint.is_some(),
            looked_up: matches.is_some(),
            recordings,
        }
    }
}

/// A track of a release, flattened.
#[derive(Debug, Clone)]
pub struct TrackInfo {
    pub medium: usize,
    pub track: usize,
    pub disc: u32,
    pub position: u32,
    pub title: String,
    pub length: Option<f64>,
    pub recording: String,
}

pub fn tracks(release: &Release) -> Vec<TrackInfo> {
    let mut tracks = Vec::new();
    for (mi, medium) in release.media.iter().enumerate() {
        for (ti, track) in medium.tracks.iter().enumerate() {
            tracks.push(TrackInfo {
                medium: mi,
                track: ti,
                disc: medium.position,
                position: track.position,
                title: track.title.clone(),
                length: track.length.map(|ms| ms as f64 / 1000.0),
                recording: track.recording.id.clone(),
            });
        }
    }
    tracks
}

/// Lowercase letters and digits, words separated by single spaces, in
/// composed Unicode, so file names from macOS compare equal.
fn normalize(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    text.nfc()
        .map(|c| if c.is_alphanumeric() { c.to_lowercase().next().unwrap_or(c) } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A title guessed from a file name: "01 - Intro" gives "Intro".
fn title_from_stem(stem: &str) -> &str {
    stem.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '_'))
}

/// The leading number of a tag value like "3" or "3/12".
fn tag_number(tags: &Metadata, name: &str) -> Option<u32> {
    let value = tags.get(name)?.first()?;
    let digits: String = value.trim().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// One piece of evidence for a file being a track.
#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    pub kind: SignalKind,
    /// The value on the release track, for display.
    pub track: String,
    /// The value from the file, for display.
    pub file: String,
    /// Contribution to the pair score; 0 when there's nothing to compare.
    pub score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalKind {
    Fingerprint,
    Length,
    Number,
    Title,
    RecordingId,
}


/// The evidence for a file being this track. Signals with nothing to compare
/// (no fingerprint, no tag) are included with a score of 0, so the UI can
/// say what's missing.
pub fn pair_signals(file: &FileInfo, track: &TrackInfo, multi_disc: bool) -> Vec<Signal> {
    let mut signals = Vec::new();

    // Fingerprint: strong evidence either way, if AcoustID knows the file.
    let (fp_file, fp_score) = if !file.fingerprinted {
        ("not fingerprinted".to_string(), 0.0)
    } else if !file.looked_up {
        ("AcoustID lookup failed".to_string(), 0.0)
    } else if file.recordings.is_empty() {
        ("unknown to AcoustID".to_string(), 0.0)
    } else {
        match file.recordings.iter().find(|l| l.id == track.recording) {
            Some(link) => {
                let sources = match (link.sources, link.best_sources) {
                    (_, 0) => String::new(),
                    (n, best) if n == best => format!(" · {n} sources"),
                    (n, best) => format!(" · {n} vs {best} sources"),
                };
                (format!("AcoustID {:.2}{sources}", link.score), 6.0 * link.support())
            }
            None => ("different recording".to_string(), -2.0),
        }
    };
    signals.push(Signal {
        kind: SignalKind::Fingerprint,
        track: String::new(),
        file: fp_file,
        score: fp_score,
    });

    // Duration: a few seconds off is normal between editions.
    let score = match (file.duration, track.length) {
        (Some(a), Some(b)) => {
            let d = (a - b).abs() / 3.0;
            (2.0 - d * d / 2.0).max(-6.0)
        }
        _ => 0.0,
    };
    signals.push(Signal {
        kind: SignalKind::Length,
        track: track.length.map(crate::format_length).unwrap_or_default(),
        file: file.duration.map(crate::format_length).unwrap_or_default(),
        score,
    });

    // Track and disc number from the existing tags.
    let number = tag_number(&file.tags, "tracknumber");
    let disc = tag_number(&file.tags, "discnumber");
    let score = match number {
        Some(n) if n != track.position || disc.is_some_and(|d| d != track.disc) => -1.0,
        Some(_) if disc.is_none() && multi_disc => 1.0,
        Some(_) => 2.0,
        None => 0.0,
    };
    let show = |disc: Option<u32>, n: Option<u32>| match (disc, n) {
        (Some(d), Some(n)) if multi_disc => format!("{d}-{n:02}"),
        (_, Some(n)) => n.to_string(),
        _ => String::new(),
    };
    signals.push(Signal {
        kind: SignalKind::Number,
        track: show(Some(track.disc), Some(track.position)),
        file: show(disc, number),
        score,
    });

    // Title, from the tags or the file name.
    let title = file
        .tags
        .get("title")
        .and_then(|v| v.first())
        .map(String::as_str)
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| title_from_stem(&file.stem));
    let (a, b) = (normalize(title), normalize(&track.title));
    let score = if !a.is_empty() && !b.is_empty() {
        4.0 * (strsim::normalized_levenshtein(&a, &b) - 0.5)
    } else {
        0.0
    };
    signals.push(Signal {
        kind: SignalKind::Title,
        track: track.title.clone(),
        file: title.to_string(),
        score,
    });

    // Recording ID from an earlier tagging, when present.
    if let Some(id) = file.tags.get("musicbrainz_recordingid").and_then(|v| v.first()) {
        signals.push(Signal {
            kind: SignalKind::RecordingId,
            track: String::new(),
            file: if *id == track.recording { "same".into() } else { "different".into() },
            score: if *id == track.recording { 4.0 } else { -1.0 },
        });
    }

    signals
}

/// The score of a file being this track.
pub fn pair_score(file: &FileInfo, track: &TrackInfo, multi_disc: bool) -> f64 {
    pair_signals(file, track, multi_disc).iter().map(|s| s.score).sum()
}

/// Cost of a track with no file.
const MISSING_TRACK: f64 = 1.0;
/// Cost of a file with no track.
const UNMATCHED_FILE: f64 = 2.0;

#[derive(Debug, Clone)]
pub struct Assignment {
    /// For each file, the index into the track list and the pair score.
    pub files: Vec<Option<(usize, f64)>>,
    /// Indexes of tracks with no file.
    pub missing: Vec<usize>,
    /// How well the release explains the files. Higher is better.
    pub score: f64,
}

impl Assignment {
    /// Matches a file to a track, or to none, as the user chose. A file
    /// that was on the track gets the file's old one in exchange, so
    /// fixing two swapped files is one step. `score` gives the pair score
    /// of a file and a track. The release score stays: it says how well
    /// the release fits, and is for comparing releases.
    pub fn set(&mut self, file: usize, track: Option<usize>, track_count: usize, score: impl Fn(usize, usize) -> f64) {
        let old = self.files[file].map(|(t, _)| t);
        if let Some(t) = track
            && let Some(other) = (0..self.files.len()).find(|&j| j != file && self.files[j].is_some_and(|(k, _)| k == t))
        {
            self.files[other] = old.map(|o| (o, score(other, o)));
        }
        self.files[file] = track.map(|t| (t, score(file, t)));
        self.missing = (0..track_count)
            .filter(|&t| !self.files.iter().any(|m| m.is_some_and(|(j, _)| j == t)))
            .collect();
    }
}

/// Whether the tracks are on more than one disc.
pub fn is_multi_disc(tracks: &[TrackInfo]) -> bool {
    tracks.iter().any(|t| t.disc != tracks[0].disc)
}

/// Assigns files to tracks one-to-one, maximizing the total score.
pub fn assign(files: &[FileInfo], tracks: &[TrackInfo]) -> Assignment {
    let multi_disc = is_multi_disc(tracks);
    let scores: Vec<Vec<f64>> = files
        .iter()
        .map(|f| tracks.iter().map(|t| pair_score(f, t, multi_disc)).collect())
        .collect();

    // One column per track, plus one "no track" column per file, worth 0.
    let columns = tracks.len() + files.len();
    let mut weights = Matrix::new(files.len(), columns, 0i64);
    for (i, row) in scores.iter().enumerate() {
        for (j, s) in row.iter().enumerate() {
            weights[(i, j)] = (s * 1000.0).round() as i64;
        }
    }
    let assigned = if files.is_empty() {
        Vec::new()
    } else {
        kuhn_munkres(&weights).1
    };

    let mut result = Assignment {
        files: Vec::new(),
        missing: Vec::new(),
        score: 0.0,
    };
    let mut used = vec![false; tracks.len()];
    for (i, &j) in assigned.iter().enumerate() {
        if j < tracks.len() && scores[i][j] > 0.0 {
            used[j] = true;
            result.score += scores[i][j];
            result.files.push(Some((j, scores[i][j])));
        } else {
            result.score -= UNMATCHED_FILE;
            result.files.push(None);
        }
    }
    result.missing = (0..tracks.len()).filter(|&j| !used[j]).collect();
    result.score -= MISSING_TRACK * result.missing.len() as f64;
    result
}

/// Score for files already tagged with this release ID: +1 per file. Editions
/// of an album often fit equally well, and an earlier choice settles it.
pub fn existing_release_score(files: &[FileInfo], release_id: &str) -> f64 {
    files
        .iter()
        .filter(|f| f.tags.get("musicbrainz_albumid").is_some_and(|ids| ids.iter().any(|id| id == release_id)))
        .count() as f64
}

/// Candidate release IDs, best first, from AcoustID matches and existing
/// release IDs in the tags. Ranked by how many files they contain, then by
/// how close their track count is to the number of files.
pub fn candidate_releases(files: &[FileInfo], matches: &[Vec<acoustid::Match>]) -> Vec<String> {
    struct Candidate {
        files: usize,
        track_count: Option<u32>,
        from_tags: bool,
    }
    let mut candidates: HashMap<String, Candidate> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut add = |id: &str, track_count: Option<u32>, from_tags: bool, seen: &mut Vec<String>| {
        if seen.iter().any(|s| s == id) {
            return;
        }
        seen.push(id.to_string());
        let c = candidates.entry(id.to_string()).or_insert_with(|| {
            order.push(id.to_string());
            Candidate {
                files: 0,
                track_count,
                from_tags,
            }
        });
        c.files += 1;
        c.track_count = c.track_count.or(track_count);
        c.from_tags |= from_tags;
    };
    for (file, file_matches) in files.iter().zip(matches) {
        let mut seen = Vec::new();
        for id in file.tags.get("musicbrainz_albumid").into_iter().flatten() {
            add(id, None, true, &mut seen);
        }
        for m in file_matches {
            for recording in &m.recordings {
                for release in &recording.releases {
                    add(&release.id, release.track_count, false, &mut seen);
                }
            }
        }
    }
    // Coverage first, so a partial album beats singles containing one of its
    // tracks; then how close the track count is to the number of files.
    // Stable sort keeps the AcoustID order for ties.
    let n = files.len() as i64;
    let key = |c: &Candidate| {
        let coverage = c.files + if c.from_tags { 2 } else { 0 };
        let fit = c.track_count.map_or(i64::MAX, |t| (i64::from(t) - n).abs());
        (std::cmp::Reverse(coverage), fit)
    };
    order.sort_by_key(|id| key(&candidates[id]));
    order
}

/// The match quality shown in the UI, 1 to 3.
pub fn quality(score: f64) -> u8 {
    if score >= 6.0 {
        3
    } else if score >= 3.0 {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(title: &str, number: &str, duration: f64) -> FileInfo {
        let mut tags = Metadata::new();
        if !title.is_empty() {
            tags.set("title", vec![title.into()]);
        }
        if !number.is_empty() {
            tags.set("tracknumber", vec![number.into()]);
        }
        FileInfo {
            duration: Some(duration),
            tags,
            stem: String::new(),
            fingerprinted: true,
            looked_up: true,
            recordings: Vec::new(),
        }
    }

    fn track(position: u32, title: &str, length: f64) -> TrackInfo {
        TrackInfo {
            medium: 0,
            track: position as usize - 1,
            disc: 1,
            position,
            title: title.into(),
            length: Some(length),
            recording: format!("rec{position}"),
        }
    }

    #[test]
    fn assigns_one_to_one() {
        // File A is a slightly better fit for track 1 than file B, but B
        // only fits track 1, so A goes to track 2.
        let tracks = [track(1, "Song", 200.0), track(2, "Song (reprise)", 202.0)];
        let mut a = file("Song", "", 201.0);
        let link = |id: &str, score| Linked { id: id.into(), score, sources: 0, best_sources: 0 };
        a.recordings = vec![link("rec1", 0.9), link("rec2", 0.85)];
        let mut b = file("Song", "", 200.0);
        b.recordings = vec![link("rec1", 0.9)];
        let result = assign(&[a, b], &tracks);
        assert_eq!(result.files[0].map(|(t, _)| t), Some(1));
        assert_eq!(result.files[1].map(|(t, _)| t), Some(0));
        assert!(result.missing.is_empty());
    }

    #[test]
    fn unrelated_files_stay_unmatched() {
        let tracks = [track(1, "Intro", 46.0), track(2, "Break & Enter", 504.0)];
        let files = [file("Intro", "1", 46.0), file("Something Else", "7", 180.0)];
        let result = assign(&files, &tracks);
        assert_eq!(result.files[0].map(|(t, _)| t), Some(0));
        assert_eq!(result.files[1], None);
        assert_eq!(result.missing, [1]);
    }

    #[test]
    fn existing_release_ids_count() {
        let mut a = file("A", "1", 1.0);
        a.tags.set("musicbrainz_albumid", vec!["rel".into()]);
        let b = file("B", "2", 1.0);
        assert_eq!(existing_release_score(&[a, b], "rel"), 1.0);
    }

    #[test]
    fn signals_explain_the_score() {
        let mut f = file("Intro", "", 47.0);
        f.fingerprinted = false;
        let t = track(1, "Intro", 46.0);
        let signals = pair_signals(&f, &t, false);
        let fp = &signals[0];
        assert_eq!((fp.kind, fp.file.as_str(), fp.score), (SignalKind::Fingerprint, "not fingerprinted", 0.0));
        let length = &signals[1];
        assert_eq!((length.track.as_str(), length.file.as_str()), ("0:46", "0:47"));
        assert_eq!(signals[2].score, 0.0); // no track number tag
        assert_eq!(pair_score(&f, &t, false), signals.iter().map(|s| s.score).sum::<f64>());
    }

    #[test]
    fn partial_albums_beat_singles() {
        use acoustid::{Match, Recording, Release};
        let release = |id: &str, tracks| Release {
            id: id.into(),
            title: None,
            artists: vec![],
            country: None,
            date: None,
            track_count: Some(tracks),
            mediums: vec![],
        };
        // File 1 is on the album and a 4-track single, file 2 only on the album.
        let matches = vec![
            vec![Match {
                score: 1.0,
                recordings: vec![Recording {
                    sources: 1,
                    id: "r1".into(),
                    releases: vec![release("single", 4), release("album", 13)],
                }],
            }],
            vec![Match {
                score: 1.0,
                recordings: vec![Recording {
                    sources: 1,
                    id: "r2".into(),
                    releases: vec![release("album", 13)],
                }],
            }],
        ];
        let files = vec![FileInfo::default(), FileInfo::default()];
        assert_eq!(candidate_releases(&files, &matches), ["album", "single"]);
    }

    #[test]
    fn weakly_supported_links_count_less() {
        use acoustid::{Match, Recording};
        let recording = |id: &str, sources| Recording { id: id.into(), releases: vec![], sources };
        // rec2 is weaker on the first AcoustID track, but on its own track
        // it's the best link, and that one counts.
        let matches = [
            Match { score: 1.0, recordings: vec![recording("rec1", 400), recording("rec2", 100)] },
            Match { score: 0.6, recordings: vec![recording("rec2", 30)] },
            Match { score: 1.0, recordings: vec![recording("rec3", 400), recording("rec4", 25)] },
        ];
        let mut f = FileInfo::new(Metadata::new(), "Song".into(), None, Some(200.0), Some(&matches));
        f.fingerprinted = true;
        let fingerprint = |t| pair_signals(&f, &track(t, "Song", 200.0), false)[0].clone();
        assert_eq!((fingerprint(1).file.as_str(), fingerprint(1).score), ("AcoustID 1.00 · 400 sources", 6.0));
        assert_eq!(fingerprint(2).file, "AcoustID 0.60 · 30 sources");
        assert!((fingerprint(2).score - 3.6).abs() < 1e-9);
        assert_eq!((fingerprint(4).file.as_str(), fingerprint(4).score), ("AcoustID 1.00 · 25 vs 400 sources", 1.5));
    }

    #[test]
    fn manual_matches() {
        let score = |f: usize, t: usize| (10 * f + t) as f64;
        let mut a = Assignment { files: vec![Some((0, 0.0)), None, Some((1, 0.0))], missing: vec![2], score: 3.0 };
        // Two files swap tracks.
        a.set(0, Some(1), 3, score);
        assert_eq!(a.files, [Some((1, 1.0)), None, Some((0, 20.0))]);
        assert_eq!(a.missing, [2]);
        // An unmatched file takes a track; the file on it is left with none.
        a.set(1, Some(0), 3, score);
        assert_eq!(a.files, [Some((1, 1.0)), Some((0, 10.0)), None]);
        a.set(1, Some(2), 3, score);
        assert_eq!(a.missing, [0]);
        a.set(1, None, 3, score);
        assert_eq!(a.files, [Some((1, 1.0)), None, None]);
        assert_eq!(a.missing, [0, 2]);
        assert_eq!(a.score, 3.0);
    }

    #[test]
    fn titles_from_file_names() {
        assert_eq!(title_from_stem("01 - Intro"), "Intro");
        assert_eq!(title_from_stem("1-03_Their Law"), "Their Law");
        assert_eq!(normalize("Break & Enter!"), "break enter");
    }
}
