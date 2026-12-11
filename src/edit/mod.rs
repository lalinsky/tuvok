//! Edit mode: manual tag editing for a set of files.

mod input;
mod plan;
mod textdiff;
mod ui;

pub use plan::{FileNaming, FilePlan, SaveResult, Saving};

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::{ListState, TableState};
use ratatui_textarea::TextArea;

use crate::formats::{self, Format, Reading};
use crate::metadata::{self, Metadata};
use crate::tags;
use input::{Input, InputResult};

pub struct FileEntry {
    pub path: PathBuf,
    /// Path shown in the UI, relative to the common directory of all files.
    pub display: String,
    pub format: Format,
    /// How the file was read, and so how saving reads it again.
    pub reading: Reading,
    /// Tags as they are in the file.
    pub original: Metadata,
    /// Tags with the user's changes.
    pub metadata: Metadata,
    /// Tags before the user's changes: `original` in edit mode, the file's
    /// tags with the release's applied in import mode. The user's changes
    /// are the differences from this, and are kept when it changes.
    pub base: Metadata,
    /// The release track this file was matched to, in import mode.
    pub track: Option<TrackLabel>,
    /// For a file matched to no track, the track that fits it best, to
    /// show why it didn't fit.
    pub closest: Option<TrackLabel>,
    /// Whether this is a copy saving made; it's moved, not copied again.
    pub copied: bool,
    /// The file's place in the order it was loaded in. It identifies the
    /// file to the album source, also after saving moved it.
    pub source: usize,
}

/// A release track shown next to a file in import mode.
#[derive(Debug, Clone)]
pub struct TrackLabel {
    pub disc: u32,
    pub position: u32,
    pub title: String,
    /// Match quality, 1 to 3.
    pub quality: u8,
    /// The evidence behind the match, for the match line.
    pub signals: Vec<MatchSignal>,
}

/// One piece of evidence for a file matching a track.
#[derive(Debug, Clone)]
pub struct MatchSignal {
    /// Short label, e.g. "length".
    pub name: String,
    pub value: MatchValue,
    /// Positive supports the match, negative contradicts it, 0 is unknown.
    pub score: f64,
}

/// What a match signal compared.
#[derive(Debug, Clone)]
pub enum MatchValue {
    /// A finding, like "AcoustID 0.97".
    Note(String),
    /// Values on the track and in the file, shown as an inline diff.
    Text { track: String, file: String },
    /// Lengths in seconds, of the track and the file.
    Length { track: Option<f64>, file: Option<f64> },
}

/// A candidate release, as shown in the release picker.
#[derive(Debug, Clone, Default)]
pub struct CandidateRow {
    /// Index to pass to `AlbumSource::select`.
    pub index: usize,
    /// Match score; `None` if the release hasn't been fetched yet.
    pub score: Option<f64>,
    pub date: String,
    pub country: String,
    pub format: String,
    pub label: String,
    pub barcode: String,
    /// Matched and total tracks, e.g. "12/13", or just the total.
    pub tracks: String,
    /// Average length difference of the matched tracks, in seconds.
    pub length_diff: Option<f64>,
    /// Artist, title and disambiguation.
    pub title: String,
    /// Why the release couldn't be fetched, if it couldn't.
    pub error: Option<String>,
}

impl CandidateRow {
    fn matches(&self, filter: &str) -> bool {
        let filter = filter.to_lowercase();
        [&self.date, &self.country, &self.format, &self.label, &self.barcode, &self.title]
            .iter()
            .any(|field| field.to_lowercase().contains(&filter))
    }
}

/// The new state of the album after choosing another release.
pub struct AlbumUpdate {
    pub album: AlbumInfo,
    pub files: Vec<FileUpdate>,
}

pub struct FileUpdate {
    /// `FileEntry::source` of the file.
    pub source: usize,
    /// The file's tags with the release's tags applied.
    pub base: Metadata,
    pub track: Option<TrackLabel>,
    pub closest: Option<TrackLabel>,
}

/// A release track a file can be matched to, in the track picker.
#[derive(Debug, Clone)]
pub struct TrackChoice {
    /// Index to pass to `AlbumSource::assign`.
    pub index: usize,
    /// The track, with the evidence for the file being it.
    pub label: TrackLabel,
    pub length: Option<f64>,
    /// `FileEntry::source` of the file matched to it now, if any.
    pub file: Option<usize>,
    /// How well the file fits the track; higher is better.
    pub score: f64,
}

/// Where import mode gets releases from. Calls may block on the network.
pub trait AlbumSource {
    /// The candidates, best first.
    fn candidates(&self) -> Vec<CandidateRow>;
    /// The index of the release in use; `None` until one is chosen, when
    /// import found none to start with.
    fn current(&self) -> Option<usize>;
    /// Switches to a candidate, fetching it if needed.
    fn select(&mut self, index: usize) -> Result<AlbumUpdate>;
    /// Adds the release or release group a MusicBrainz URL or MBID points
    /// to. Returns the candidate to switch to for a single release, `None`
    /// when several releases were added.
    fn add(&mut self, text: &str) -> Result<Option<usize>>;
    /// The release's tracks in release order, with how well a file fits
    /// each.
    fn track_choices(&self, file: usize) -> Vec<TrackChoice>;
    /// Matches a file to a track by hand, or to none. A file that was on
    /// the track gets the file's old one.
    fn assign(&mut self, file: usize, track: Option<usize>) -> AlbumUpdate;
    /// Matches the files to the current release's tracks automatically
    /// again, dropping the matches made by hand.
    fn rematch(&mut self) -> AlbumUpdate;
}

/// Work to do after the next redraw, so the screen shows that it's happening.
enum Pending {
    Select(usize),
    Add(String),
}

/// A release track with no file.
#[derive(Debug, Clone)]
pub struct MissingTrack {
    pub disc: u32,
    pub position: u32,
    pub title: String,
}

/// The release being imported, shown in the header.
#[derive(Debug, Clone, Default)]
pub struct AlbumInfo {
    pub title: String,
    /// Release tracks with no file.
    pub missing: Vec<MissingTrack>,
    /// Whether the release has more than one disc.
    pub multi_disc: bool,
    /// Problems found while importing, e.g. files fpcalc couldn't read.
    pub warnings: Vec<String>,
    /// The release's MusicBrainz page.
    pub url: String,
    /// The release's disambiguation, `%_releasecomment%` in naming scripts.
    pub release_comment: String,
}

/// A message on the bottom line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    /// When a notice goes away by itself. Messages that need reading, like
    /// problems, stay until the next key press.
    pub expires: Option<Instant>,
}

/// How long a notice stays.
pub const NOTICE_TIME: Duration = Duration::from_secs(4);
/// Dots after a notice, one fewer as its time runs out.
pub const NOTICE_DOTS: u32 = 6;

impl Status {
    /// How much of a notice's time is left, from 1 to 0.
    pub fn remaining(&self) -> Option<f64> {
        let expires = self.expires?;
        let left = expires.saturating_duration_since(Instant::now());
        Some(left.as_secs_f64() / NOTICE_TIME.as_secs_f64())
    }
}

impl FileEntry {
    pub fn is_modified(&self) -> bool {
        self.original != self.metadata
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowValue {
    /// All target files have the same values (empty when none has the field).
    Same(Vec<String>),
    /// The target files differ; the number of distinct values.
    Mixed(usize),
}

#[derive(Debug, Clone)]
pub struct TagRow {
    pub name: String,
    /// The name as shown: the internal name for native fields, the name the
    /// format stores otherwise.
    pub label: String,
    /// Whether tuvok interprets the field (see [`tags::is_native`]).
    pub native: bool,
    pub value: RowValue,
    /// The values in the files, to show what a removal removes.
    pub original: RowValue,
    pub modified: bool,
}

impl TagRow {
    /// A row for a field being added or edited that no file has yet.
    pub fn new_field(name: String) -> Self {
        Self {
            label: name.clone(),
            native: true,
            name,
            value: RowValue::Same(vec![]),
            original: RowValue::Same(vec![]),
            modified: true,
        }
    }

    /// Whether the field is being removed from all target files.
    pub fn removed(&self) -> bool {
        self.value == RowValue::Same(vec![]) && self.original != RowValue::Same(vec![])
    }
}

fn row_value(per_file: &[&[String]]) -> RowValue {
    let distinct: HashSet<&[String]> = per_file.iter().copied().collect();
    if distinct.len() == 1 {
        RowValue::Same(per_file[0].to_vec())
    } else {
        RowValue::Mixed(distinct.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Files,
    Tags,
}

pub enum Mode {
    Normal,
    /// Entering a new field name. `menu` is whether the completion menu is
    /// open and `choice` the highlighted entry in it.
    AddField { input: Input, choice: usize, menu: bool },
    /// Editing the values of a field inline.
    EditValue { field: String, mixed: bool, input: Input },
    /// Editing in a text editor popup: the values one per line (`list`),
    /// or a single multi-line value (lyrics).
    EditText {
        field: String,
        mixed: bool,
        list: bool,
        editor: Box<TextArea<'static>>,
    },
    /// The save overview: what happens to each file. `expanded` are the
    /// plans whose tag changes are shown.
    ConfirmSave {
        plans: Vec<FilePlan>,
        cursor: usize,
        expanded: BTreeSet<usize>,
        /// First line shown, kept by the drawing code.
        offset: usize,
    },
    /// Saving the files, showing how far it got.
    Saving(Saving),
    /// Asking before quitting: `saving` files saving would change, and
    /// `ignored` unmatched files with edits that saving leaves out.
    ConfirmQuit { saving: usize, ignored: usize },
    /// Showing the import warnings.
    Warnings,
    /// Showing all keys, scrolled down by `offset` lines when they don't
    /// fit.
    Help { offset: usize },
    /// Choosing another release. `choice` indexes the rows that pass the
    /// filter; `paste` is the URL being entered.
    Picker {
        rows: Vec<CandidateRow>,
        choice: usize,
        filter: Input,
        filtering: bool,
        paste: Option<Input>,
    },
    /// Asking for the release, when import found none to start with: the
    /// AcoustID lookup failed or found nothing, the files weren't scanned
    /// and their tags name none, or none could be fetched.
    AskRelease {
        input: Input,
        /// Why the last release given couldn't be used.
        error: Option<String>,
    },
    /// Choosing the track for a file by hand.
    TrackPicker {
        /// `FileEntry::source` of the file.
        file: usize,
        choices: Vec<TrackChoice>,
        /// Index into `choices`; one past the end is "no track".
        cursor: usize,
        /// The first row shown.
        offset: usize,
    },
}

pub struct App {
    pub files: Vec<FileEntry>,
    /// Set in import mode.
    pub album: Option<AlbumInfo>,
    pub selected: BTreeSet<usize>,
    pub focus: Focus,
    pub mode: Mode,
    pub status: Option<Status>,
    pub file_state: ListState,
    /// First visible row of the track list in import mode, where rows
    /// include missing tracks and so differ from file indexes.
    pub list_offset: usize,
    pub tag_state: TableState,
    /// Releases to choose from, in import mode.
    source: Option<Box<dyn AlbumSource>>,
    /// How saving renames or moves files; `None` leaves them in place.
    pub naming: Option<FileNaming>,
    /// The folder the files were loaded from. Saving removes folders it
    /// empties up to this one, never above.
    source_root: PathBuf,
    pending: Option<Pending>,
    quit: bool,
    /// Why import has no release, shown when asking for one.
    no_release_reason: String,
}

/// Loads the files. Returns the loaded entries and errors for files that
/// could not be loaded. Files are read completely; with `lenient`, a file
/// that can't be is read leniently instead of skipped.
pub fn load_files(paths: &[PathBuf], lenient: bool) -> (Vec<FileEntry>, Vec<String>) {
    // Absolute, so paths compare with where saving puts files.
    let paths: Vec<PathBuf> = paths
        .iter()
        .map(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone()))
        .collect();
    let root = common_dir(&paths);
    let mut files = Vec::new();
    let mut errors = Vec::new();
    for path in &paths {
        let mut reading = Reading::Complete;
        let mut loaded = formats::load(path, reading);
        if lenient && loaded.is_err() {
            reading = Reading::Lenient;
            loaded = formats::load(path, reading);
        }
        match loaded {
            Ok((format, metadata)) => {
                let display = path
                    .strip_prefix(&root)
                    .unwrap_or(path)
                    .display()
                    .to_string();
                files.push(FileEntry {
                    path: path.clone(),
                    display,
                    format,
                    reading,
                    original: metadata.clone(),
                    base: metadata.clone(),
                    metadata,
                    track: None,
                    closest: None,
                    copied: false,
                    source: files.len(),
                });
            }
            Err(err) => errors.push(format!("{}: {err:#}", path.display())),
        }
    }
    (files, errors)
}

fn common_dir(paths: &[PathBuf]) -> PathBuf {
    let mut iter = paths.iter().filter_map(|p| p.parent());
    let Some(first) = iter.next() else {
        return PathBuf::new();
    };
    let mut common = first.to_path_buf();
    for dir in iter {
        while !dir.starts_with(&common) {
            if !common.pop() {
                return PathBuf::new();
            }
        }
    }
    common
}

/// Runs the editor in edit mode, which leaves files where they are.
pub fn run(files: Vec<FileEntry>, skipped: usize) -> Result<()> {
    run_album(files, None, None, None, skipped, None)
}

/// Runs the editor. In import mode, `album` is shown in the header and
/// `source` provides other releases to switch to.
pub fn run_album(
    files: Vec<FileEntry>,
    album: Option<AlbumInfo>,
    source: Option<Box<dyn AlbumSource>>,
    naming: Option<FileNaming>,
    skipped: usize,
    no_release: Option<String>,
) -> Result<()> {
    let mut app = App::new(files);
    app.source = source;
    app.naming = naming;
    let mut problems = Vec::new();
    if skipped > 0 {
        problems.push(format!("Skipped {skipped} file(s) that could not be loaded"));
    }
    if let Some(warning) = album.as_ref().and_then(|a| a.warnings.first()) {
        let more = album.as_ref().map_or(0, |a| a.warnings.len() - 1);
        problems.push(if more > 0 { format!("{warning} (and {more} more)") } else { warning.clone() });
    }
    if !problems.is_empty() {
        app.message(problems.join(" · "));
    }
    app.album = album;
    // Without a release to start with, the user is asked for one.
    if let Some(reason) = no_release {
        app.no_release_reason = reason;
        app.ask_release(None);
    }
    let mut terminal = ratatui::init();
    // Pastes come as one event instead of a key per character. The
    // terminal gets its normal pasting back also after a panic.
    let _ = ratatui::crossterm::execute!(std::io::stdout(), event::EnableBracketedPaste);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = ratatui::crossterm::execute!(std::io::stdout(), event::DisableBracketedPaste);
        hook(info);
    }));
    let result = app.run(&mut terminal);
    let _ = ratatui::crossterm::execute!(std::io::stdout(), event::DisableBracketedPaste);
    ratatui::restore();
    result
}

impl App {
    pub fn new(files: Vec<FileEntry>) -> Self {
        let source_root = common_dir(&files.iter().map(|f| f.path.clone()).collect::<Vec<_>>());
        Self {
            source_root,
            files,
            album: None,
            selected: BTreeSet::new(),
            focus: Focus::Files,
            mode: Mode::Normal,
            status: None,
            file_state: ListState::default().with_selected(Some(0)),
            list_offset: 0,
            tag_state: TableState::default().with_selected(Some(0)),
            source: None,
            naming: None,
            pending: None,
            quit: false,
            no_release_reason: String::new(),
        }
    }

    /// Shows a message that goes away by itself after a while.
    fn notice(&mut self, text: impl Into<String>) {
        self.status = Some(Status { text: text.into(), expires: Some(Instant::now() + NOTICE_TIME) });
    }

    /// Shows a message until the next key press.
    fn message(&mut self, text: impl Into<String>) {
        self.status = Some(Status { text: text.into(), expires: None });
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        while !self.quit {
            terminal.draw(|frame| ui::draw(frame, self))?;
            if let Some(pending) = self.pending.take() {
                self.run_pending(pending);
                continue;
            }
            // One file at a time, redrawing in between. Keys pressed
            // meanwhile are dropped, so they don't act on what comes after.
            if self.save_step() {
                while event::poll(Duration::ZERO)? {
                    event::read()?;
                }
                continue;
            }
            // While a notice counts down, redraw when the next dot goes.
            if let Some(expires) = self.status.as_ref().and_then(|s| s.expires) {
                let left = expires.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    self.status = None;
                    continue;
                }
                let step = NOTICE_TIME / NOTICE_DOTS;
                let wait = Duration::from_nanos((left.as_nanos() % step.as_nanos()) as u64);
                if !event::poll(if wait.is_zero() { step } else { wait })? {
                    continue;
                }
            }
            // Everything typed or pasted since the last redraw is handled
            // before the next one, but work that shows progress, like
            // fetching a release, gets its redraw first.
            loop {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => self.handle_key(key),
                    Event::Paste(text) => self.handle_paste(&text),
                    _ => {}
                }
                if self.quit || self.pending.is_some() || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Pasted text goes into the text being edited, if any.
    fn handle_paste(&mut self, text: &str) {
        match &mut self.mode {
            Mode::AddField { input, choice, .. } => {
                input.insert_str(text);
                *choice = 0;
            }
            Mode::EditValue { input, .. } => input.insert_str(text),
            // Terminals paste line breaks as \r, and tabs would be kept
            // as they are; neither belongs in a tag.
            Mode::EditText { editor, .. } => {
                editor.insert_str(text.replace("\r\n", "\n").replace(['\r'], "\n").replace('\t', " "));
            }
            Mode::Picker { paste: Some(input), .. } | Mode::AskRelease { input, .. } => input.insert_str(text),
            Mode::Picker { filter, filtering: true, choice, .. } => {
                filter.insert_str(text);
                *choice = 0;
            }
            _ => {}
        }
    }

    fn run_pending(&mut self, pending: Pending) {
        let Some(source) = self.source.as_mut() else { return };
        let index = match pending {
            Pending::Select(index) => Ok(Some(index)),
            Pending::Add(text) => source.add(&text),
        };
        match index {
            // Pasted the release already in use.
            Ok(Some(index)) if Some(index) == source.current() => {
                let title = self.album.as_ref().map(|a| a.title.clone()).unwrap_or_default();
                self.notice(format!("Already using {title}"));
            }
            Ok(Some(index)) => match source.select(index) {
                Ok(update) => {
                    self.notice(format!("Switched to {}", update.album.title));
                    self.apply_update(update);
                }
                // Back to the picker, which shows the failure.
                Err(err) => {
                    self.message(format!("{err:#}"));
                    self.open_picker();
                }
            },
            Ok(None) => {
                // Several releases were added: show them.
                self.status = None;
                self.open_picker();
            }
            // A pasted release that can't be used, while there's none yet:
            // ask again, saying why.
            Err(err) if !self.has_release() => {
                self.status = None;
                self.ask_release(Some(format!("{err:#}")));
            }
            Err(err) => {
                self.message(format!("{err:#}"));
                self.open_picker();
            }
        }
    }

    /// Asks for the release, showing why the last one couldn't be used.
    fn ask_release(&mut self, error: Option<String>) {
        self.mode = Mode::AskRelease { input: Input::default(), error };
    }

    /// Opens the track picker for the file under the cursor, on the track
    /// it's matched to, or the best fitting one.
    fn open_track_picker(&mut self) {
        let (Some(source), Some(file)) = (self.source.as_ref(), self.files.get(self.cursor())) else { return };
        let choices = source.track_choices(file.source);
        let best = choices.iter().enumerate().max_by(|a, b| a.1.score.total_cmp(&b.1.score)).map(|(i, _)| i);
        let cursor = choices.iter().position(|c| c.file == Some(file.source)).or(best).unwrap_or(0);
        self.mode = Mode::TrackPicker { file: file.source, choices, cursor, offset: 0 };
    }

    /// Whether a release is in use, in import mode.
    pub(super) fn has_release(&self) -> bool {
        self.source.as_ref().is_some_and(|s| s.current().is_some())
    }

    /// Redoes the automatic matching for the current release, keeping the
    /// cursor on the file it's on.
    fn rematch(&mut self) {
        let Some(source) = self.source.as_mut() else { return };
        let update = source.rematch();
        if let Some(file) = self.files.get(self.cursor()).map(|f| f.source) {
            self.apply_in_place(update, file);
        }
        self.notice("Matched automatically again");
    }

    /// Takes new matches for the same release: the view stays as it is,
    /// with the cursor on `file` and the same files selected, though the
    /// files are sorted by track again.
    fn apply_in_place(&mut self, update: AlbumUpdate, file: usize) {
        let selected: Vec<usize> = self.selected.iter().map(|&i| self.files[i].source).collect();
        self.apply_files(update);
        self.selected = (0..self.files.len()).filter(|&i| selected.contains(&self.files[i].source)).collect();
        if let Some(index) = self.files.iter().position(|f| f.source == file) {
            self.file_state.select(Some(index));
        }
        self.clamp_tag_cursor();
    }

    /// Matches a file to a track, or none, keeping the cursor on it and
    /// the selection as it was. `other` is the file that was on the track,
    /// which gets the file's old track.
    fn assign_track(&mut self, file: usize, track: Option<usize>, other: Option<usize>) {
        let Some(source) = self.source.as_mut() else { return };
        let update = source.assign(file, track);
        self.apply_in_place(update, file);

        let multi_disc = self.album.as_ref().is_some_and(|a| a.multi_disc);
        let name = |t: &TrackLabel| {
            let number = if multi_disc { format!("{}-{:02}", t.disc, t.position) } else { t.position.to_string() };
            format!("{number} {}", t.title)
        };
        let find = |source: usize| self.files.iter().find(|f| f.source == source);
        let mut text = match find(file).and_then(|f| f.track.as_ref()) {
            Some(t) => format!("Matched to {}", name(t)),
            None => "Matched to no track".into(),
        };
        if let Some(other) = other.filter(|&o| o != file).and_then(find) {
            match &other.track {
                Some(t) => text.push_str(&format!(" · {} moved to {}", other.display, name(t))),
                None => text.push_str(&format!(" · {} is now unmatched", other.display)),
            }
        }
        self.notice(text);
    }

    /// Opens the release picker, asking for a release to be pasted when
    /// there's nothing to choose from.
    fn open_picker(&mut self) {
        let Some(source) = &self.source else { return };
        let rows = source.candidates();
        let current = source.current();
        let choice = rows.iter().position(|r| Some(r.index) == current).unwrap_or(0);
        let paste = rows.is_empty().then(Input::default);
        self.mode = Mode::Picker {
            rows,
            choice,
            filter: Input::default(),
            filtering: false,
            paste,
        };
    }

    /// Switches to another release. The user's changes (differences from
    /// the old base) are applied over the new base.
    /// Switches to another release's tags and tracks, keeping the user's
    /// changes, and starts the view from the top.
    pub fn apply_update(&mut self, update: AlbumUpdate) {
        self.apply_files(update);
        self.selected.clear();
        self.file_state.select(Some(0));
        self.list_offset = 0;
        self.clamp_tag_cursor();
    }

    /// Takes the tags and tracks of an update, keeping the user's changes.
    /// Files are sorted by track again, so positions change.
    fn apply_files(&mut self, update: AlbumUpdate) {
        for entry in &mut self.files {
            let Some(file) = update.files.iter().find(|f| f.source == entry.source) else {
                continue;
            };
            let names: BTreeSet<String> = entry.base.names().chain(entry.metadata.names()).map(String::from).collect();
            let mut metadata = file.base.clone();
            for name in names {
                if entry.base.get(&name) != entry.metadata.get(&name) {
                    match entry.metadata.get(&name) {
                        Some(values) => metadata.set(&name, values.to_vec()),
                        None => metadata.remove(&name),
                    }
                }
            }
            entry.base = file.base.clone();
            entry.metadata = metadata;
            entry.track = file.track.clone();
            entry.closest = file.closest.clone();
        }
        sort_by_track(&mut self.files);
        self.album = Some(update.album);
    }

    pub fn cursor(&self) -> usize {
        self.file_state.selected().unwrap_or(0)
    }

    pub fn tag_cursor(&self) -> usize {
        self.tag_state.selected().unwrap_or(0)
    }

    /// The files the tag panel shows and edits: the selection, or the file
    /// under the cursor when nothing is selected.
    pub fn targets(&self) -> Vec<usize> {
        if self.selected.is_empty() {
            if self.files.is_empty() {
                vec![]
            } else {
                vec![self.cursor()]
            }
        } else {
            self.selected.iter().copied().collect()
        }
    }

    /// Files with changes saving writes; edits to unmatched files in
    /// import mode don't count.
    pub fn modified_count(&self) -> usize {
        (0..self.files.len()).filter(|&i| self.files[i].is_modified() && !self.ignored(i)).count()
    }

    /// Tag rows for the current targets, including fields removed by the user.
    pub fn rows(&self) -> Vec<TagRow> {
        let targets: Vec<&FileEntry> = self.targets().into_iter().map(|i| &self.files[i]).collect();

        let mut seen = HashSet::new();
        let mut names: Vec<&str> = targets
            .iter()
            .flat_map(|f| f.original.names().chain(f.metadata.names()))
            .filter(|name| seen.insert(*name))
            .collect();
        // Fields tuvok doesn't interpret go last.
        names.sort_by_key(|name| (!tags::is_native(name), metadata::field_sort_key(name)));
        let format = targets.first().map(|f| f.format);

        names
            .into_iter()
            .map(|name| {
                let values = |m: fn(&FileEntry) -> &Metadata| -> Vec<&[String]> {
                    targets.iter().map(|f| m(f).get(name).unwrap_or(&[])).collect()
                };
                let modified = targets
                    .iter()
                    .any(|f| f.original.get(name) != f.metadata.get(name));
                let native = tags::is_native(name);
                TagRow {
                    name: name.to_string(),
                    label: match format {
                        Some(format) if !native => format.stored_name(name),
                        _ => name.to_string(),
                    },
                    native,
                    value: row_value(&values(|f| &f.metadata)),
                    original: row_value(&values(|f| &f.original)),
                    modified,
                }
            })
            .collect()
    }

    fn current_row(&self) -> Option<TagRow> {
        self.rows().into_iter().nth(self.tag_cursor())
    }

    fn clamp_tag_cursor(&mut self) {
        let count = self.rows().len();
        let cursor = self.tag_cursor().min(count.saturating_sub(1));
        self.tag_state.select(Some(cursor));
    }

    fn for_each_target(&mut self, mut f: impl FnMut(&mut FileEntry)) {
        for i in self.targets() {
            f(&mut self.files[i]);
        }
    }

    pub fn set_field(&mut self, name: &str, values: Vec<String>) {
        self.for_each_target(|file| file.metadata.set(name, values.clone()));
    }

    pub fn remove_field(&mut self, name: &str) {
        self.for_each_target(|file| file.metadata.remove(name));
        self.clamp_tag_cursor();
    }

    pub fn revert_field(&mut self, name: &str) {
        self.for_each_target(|file| {
            let original = file.original.get(name).map(<[String]>::to_vec).unwrap_or_default();
            file.metadata.set(name, original);
        });
    }

    fn move_cursor(&mut self, delta: isize) {
        let (current, len) = match self.focus {
            Focus::Files => (self.cursor(), self.files.len()),
            Focus::Tags => (self.tag_cursor(), self.rows().len()),
        };
        if len == 0 {
            return;
        }
        let next = (current as isize).saturating_add(delta).clamp(0, len as isize - 1) as usize;
        match self.focus {
            Focus::Files => {
                self.file_state.select(Some(next));
                self.clamp_tag_cursor();
            }
            Focus::Tags => self.tag_state.select(Some(next)),
        }
    }

    fn toggle_selected(&mut self) {
        let cursor = self.cursor();
        if !self.selected.remove(&cursor) {
            self.selected.insert(cursor);
        }
        self.clamp_tag_cursor();
    }

    fn toggle_select_all(&mut self) {
        if self.selected.len() == self.files.len() {
            self.selected.clear();
        } else {
            self.selected = (0..self.files.len()).collect();
        }
        self.clamp_tag_cursor();
    }

    /// Starts editing a field. A single value is edited inline; several
    /// values, or any field when `list` is set, in an editor with one value
    /// per line. Lyrics and values with line breaks get a text editor for
    /// one value.
    fn start_edit(&mut self, name: String, list: bool) {
        let row = self.rows().into_iter().find(|r| r.name == name);
        let (values, mixed) = match row.map(|r| r.value) {
            Some(RowValue::Same(values)) => (values, false),
            Some(RowValue::Mixed(_)) => (vec![], true),
            None => (vec![], false),
        };
        let text = values.iter().any(|v| v.contains('\n')) || is_multiline_field(&name);
        if text && values.len() > 1 {
            self.message(format!("{name} has several multi-line values, which tuvok can't edit yet"));
            return;
        }
        enum Editor {
            Popup(Vec<String>),
            Inline(String),
        }
        let editor = if text {
            Editor::Popup(values.first().map(|v| v.lines().map(String::from).collect()).unwrap_or_default())
        } else if list || values.len() > 1 {
            Editor::Popup(values)
        } else {
            Editor::Inline(values.into_iter().next().unwrap_or_default())
        };
        self.mode = match editor {
            Editor::Popup(lines) => {
                let mut editor = TextArea::new(lines);
                editor.set_cursor_line_style(ratatui::style::Style::new());
                Mode::EditText {
                    field: name,
                    mixed,
                    list: !text,
                    editor: Box::new(editor),
                }
            }
            Editor::Inline(value) => Mode::EditValue {
                field: name,
                mixed,
                input: Input::new(value),
            },
        };
    }

    /// Applies an edited value. An empty value for a field that differs
    /// between files leaves the files alone; use `d` to remove it.
    fn commit_edit(&mut self, field: &str, mixed: bool, values: Vec<String>) {
        if mixed && values.is_empty() {
            return;
        }
        self.set_field(field, values);
        self.clamp_tag_cursor();
        self.select_row(field);
    }

    /// Field names starting with `prefix`: Picard's known tags and the names
    /// used in the loaded files that can be typed as they are. Well-known
    /// fields come first, then alphabetical. Empty for an empty prefix.
    pub fn field_completions(&self, prefix: &str) -> Vec<String> {
        let prefix = prefix.trim().to_lowercase();
        if prefix.is_empty() {
            return vec![];
        }
        let file_names = self
            .files
            .iter()
            .flat_map(|f| f.original.names().chain(f.metadata.names()))
            .filter(|name| metadata::is_valid_field_name(name) && *name == name.to_lowercase());
        let names: BTreeSet<&str> = tags::KNOWN_TAGS
            .iter()
            .map(|(name, _)| *name)
            .chain(file_names)
            .filter(|name| name.starts_with(&prefix))
            .collect();
        let mut names: Vec<&str> = names.into_iter().collect();
        // An exact match first, then well-known fields.
        names.sort_by_key(|name| (*name != prefix, metadata::field_sort_key(name)));
        names.into_iter().map(String::from).collect()
    }

    fn select_row(&mut self, name: &str) {
        if let Some(i) = self.rows().iter().position(|r| r.name == name) {
            self.tag_state.select(Some(i));
        }
    }

    /// Saves the next file, if saving; returns whether it was. Other
    /// modes are left alone.
    fn save_step(&mut self) -> bool {
        let Mode::Saving(saving) = &mut self.mode else { return false };
        let mut saving = std::mem::take(saving);
        match self.save_next(&mut saving) {
            Some(result) => {
                self.mode = Mode::Normal;
                self.saved(result);
            }
            None => self.mode = Mode::Saving(saving),
        }
        true
    }

    /// Says what saving did.
    fn saved(&mut self, result: SaveResult) {
        let verb = match self.naming.as_ref().map(|n| n.mode) {
            Some(crate::config::FileMode::Copy) => "copied",
            Some(crate::config::FileMode::Rename) => "renamed",
            _ => "moved",
        };
        let mut status = format!("Tagged {} files", result.tagged);
        if result.placed > 0 {
            status.push_str(&format!(", {verb} {}", result.placed));
        }
        if result.errors.is_empty() {
            self.notice(status);
        } else {
            status.push_str(&format!(" · {} problems: {}", result.errors.len(), result.errors.join("; ")));
            self.message(status);
        }
    }

    /// Opens the save overview, if there's anything to save.
    fn open_save(&mut self) {
        let plans = self.plan();
        if plans.is_empty() {
            self.mode = Mode::Normal;
            if self.ignored_edits() > 0 {
                self.notice("Nothing to save; edits to unmatched files aren't saved");
            } else {
                self.notice("Nothing to save");
            }
        } else {
            self.mode = Mode::ConfirmSave {
                plans,
                cursor: 0,
                expanded: BTreeSet::new(),
                offset: 0,
            };
        }
    }

    fn request_quit(&mut self) {
        // Anything saving would do counts, and so do edits to unmatched
        // files, which saving leaves out and quitting loses.
        let (saving, ignored) = (self.plan().len(), self.ignored_edits());
        if saving > 0 || ignored > 0 {
            self.mode = Mode::ConfirmQuit { saving, ignored };
        } else {
            self.quit = true;
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        let mode = std::mem::replace(&mut self.mode, Mode::Normal);
        self.mode = match mode {
            Mode::Normal => {
                self.handle_normal_key(key);
                return;
            }
            Mode::AddField { mut input, choice, menu } => {
                let completions = if menu {
                    self.field_completions(input.text())
                } else {
                    vec![]
                };
                let count = completions.len();
                match key.code {
                    // Accept the highlighted name and keep editing it.
                    KeyCode::Tab => {
                        if let Some(name) = completions.into_iter().nth(choice) {
                            input = Input::new(name);
                        }
                        Mode::AddField { input, choice: 0, menu: true }
                    }
                    KeyCode::Down if count > 0 => Mode::AddField {
                        input,
                        choice: (choice + 1) % count,
                        menu,
                    },
                    KeyCode::Up if count > 0 => Mode::AddField {
                        input,
                        choice: (choice + count - 1) % count,
                        menu,
                    },
                    // The first Esc closes the menu, so a custom name that
                    // is a prefix of a known one can be entered.
                    KeyCode::Esc if count > 0 => Mode::AddField {
                        input,
                        choice: 0,
                        menu: false,
                    },
                    _ => {
                        let before = input.text().to_string();
                        let result = input.handle_key(key);
                        match result {
                            // Typing reopens the list and resets the
                            // highlight; moving the cursor doesn't.
                            InputResult::Continue if input.text() == before => {
                                Mode::AddField { input, choice, menu }
                            }
                            InputResult::Continue => Mode::AddField { input, choice: 0, menu: true },
                            InputResult::Cancel => Mode::Normal,
                            InputResult::Submit => {
                                let name = match completions.into_iter().nth(choice) {
                                    Some(name) => name,
                                    None => input.text().trim().to_lowercase(),
                                };
                                if metadata::is_valid_field_name(&name) {
                                    self.start_edit(name, false);
                                    return;
                                }
                                self.message(format!("Invalid field name: {name:?}"));
                                Mode::AddField { input, choice, menu }
                            }
                        }
                    }
                }
            }
            // Ctrl-N adds another value: on to the list editor, with the
            // cursor on a new line.
            Mode::EditValue { field, mixed, input }
                if key.code == KeyCode::Char('n') && key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                let mut lines = vec![input.text().to_string()];
                if !input.text().is_empty() {
                    lines.push(String::new());
                }
                let mut editor = TextArea::new(lines);
                editor.set_cursor_line_style(ratatui::style::Style::new());
                editor.move_cursor(ratatui_textarea::CursorMove::Bottom);
                Mode::EditText {
                    field,
                    mixed,
                    list: true,
                    editor: Box::new(editor),
                }
            }
            Mode::EditValue { field, mixed, mut input } => match input.handle_key(key) {
                InputResult::Continue => Mode::EditValue { field, mixed, input },
                InputResult::Cancel => Mode::Normal,
                InputResult::Submit => {
                    // The text is the value, as typed.
                    let values = if input.text().is_empty() { vec![] } else { vec![input.text().to_string()] };
                    self.commit_edit(&field, mixed, values);
                    Mode::Normal
                }
            },
            Mode::EditText {
                field,
                mixed,
                list,
                mut editor,
            } => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Esc => Mode::Normal,
                    KeyCode::Char('s') if ctrl => {
                        let values = if list {
                            // One value per line; blank lines don't count.
                            editor
                                .lines()
                                .iter()
                                .filter(|line| !line.trim().is_empty())
                                .cloned()
                                .collect()
                        } else {
                            let text = editor.lines().join("\n");
                            let text = text.trim_end();
                            if text.trim().is_empty() { vec![] } else { vec![text.to_string()] }
                        };
                        self.commit_edit(&field, mixed, values);
                        Mode::Normal
                    }
                    _ => {
                        editor.input(key);
                        Mode::EditText {
                            field,
                            mixed,
                            list,
                            editor,
                        }
                    }
                }
            }
            Mode::ConfirmSave {
                plans,
                cursor,
                mut expanded,
                offset,
            } => {
                let last = plans.len().saturating_sub(1);
                let cursor = match key.code {
                    KeyCode::Char('y') => {
                        self.mode = Mode::Saving(self.start_save());
                        return;
                    }
                    KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('q') => return,
                    KeyCode::Down | KeyCode::Char('j') => (cursor + 1).min(last),
                    KeyCode::Up | KeyCode::Char('k') => cursor.saturating_sub(1),
                    KeyCode::PageDown => (cursor + 10).min(last),
                    KeyCode::PageUp => cursor.saturating_sub(10),
                    KeyCode::Home | KeyCode::Char('g') => 0,
                    KeyCode::End | KeyCode::Char('G') => last,
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        if !expanded.remove(&cursor) {
                            expanded.insert(cursor);
                        }
                        cursor
                    }
                    KeyCode::Right | KeyCode::Char('l') => {
                        expanded.insert(cursor);
                        cursor
                    }
                    KeyCode::Left | KeyCode::Char('h') => {
                        expanded.remove(&cursor);
                        cursor
                    }
                    // All details, or none if all are shown.
                    KeyCode::Char('a') => {
                        if expanded.len() == plans.len() {
                            expanded.clear();
                        } else {
                            expanded = (0..plans.len()).collect();
                        }
                        cursor
                    }
                    _ => cursor,
                };
                Mode::ConfirmSave {
                    plans,
                    cursor,
                    expanded,
                    offset,
                }
            }
            Mode::ConfirmQuit { saving, ignored } => match key.code {
                KeyCode::Char('y') => {
                    self.quit = true;
                    Mode::Normal
                }
                KeyCode::Char('s') => {
                    self.open_save();
                    return;
                }
                KeyCode::Char('n') | KeyCode::Esc => Mode::Normal,
                _ => Mode::ConfirmQuit { saving, ignored },
            },
            Mode::Warnings => Mode::Normal,
            // The run loop drops keys while saving.
            mode @ Mode::Saving(_) => mode,
            // Scrolls when it doesn't fit; drawing keeps the offset in range.
            Mode::Help { offset } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => Mode::Help { offset: offset + 1 },
                KeyCode::Up | KeyCode::Char('k') => Mode::Help { offset: offset.saturating_sub(1) },
                KeyCode::PageDown => Mode::Help { offset: offset + 10 },
                KeyCode::PageUp => Mode::Help { offset: offset.saturating_sub(10) },
                _ => Mode::Normal,
            },
            Mode::Picker {
                rows,
                choice,
                filter,
                filtering,
                paste,
            } => self.handle_picker_key(key, rows, choice, filter, filtering, paste),
            Mode::AskRelease { mut input, error } => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                if ctrl && key.code == KeyCode::Char('c') {
                    self.request_quit();
                    return;
                }
                // Releases from the files' tags, when there are any.
                if key.code == KeyCode::Tab && self.source.as_ref().is_some_and(|s| !s.candidates().is_empty()) {
                    self.open_picker();
                    return;
                }
                match input.handle_key(key) {
                    InputResult::Submit if !input.text().trim().is_empty() => {
                        let text = input.text().trim().to_string();
                        self.message(format!("Fetching {text}…"));
                        self.pending = Some(Pending::Add(text));
                        Mode::Normal
                    }
                    InputResult::Cancel => Mode::Normal,
                    _ => Mode::AskRelease { input, error },
                }
            }
            Mode::TrackPicker { file, choices, cursor, offset } => {
                // The last row is "no track".
                let last = choices.len();
                let cursor = match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => return,
                    KeyCode::Enter => {
                        let choice = choices.get(cursor);
                        self.assign_track(file, choice.map(|c| c.index), choice.and_then(|c| c.file));
                        return;
                    }
                    KeyCode::Down | KeyCode::Char('j') => (cursor + 1).min(last),
                    KeyCode::Up | KeyCode::Char('k') => cursor.saturating_sub(1),
                    KeyCode::PageDown => (cursor + 10).min(last),
                    KeyCode::PageUp => cursor.saturating_sub(10),
                    KeyCode::Home | KeyCode::Char('g') => 0,
                    KeyCode::End | KeyCode::Char('G') => last,
                    _ => cursor,
                };
                Mode::TrackPicker { file, choices, cursor, offset }
            }
        };
    }

    /// Keys in the release picker. Returns the next mode.
    fn handle_picker_key(
        &mut self,
        key: KeyEvent,
        rows: Vec<CandidateRow>,
        choice: usize,
        mut filter: Input,
        filtering: bool,
        paste: Option<Input>,
    ) -> Mode {
        // Entering a URL.
        if let Some(mut input) = paste {
            return match input.handle_key(key) {
                InputResult::Submit => {
                    let text = input.text().trim().to_string();
                    if text.is_empty() {
                        return Mode::Picker { rows, choice, filter, filtering, paste: None };
                    }
                    self.message(format!("Fetching {text}…"));
                    self.pending = Some(Pending::Add(text));
                    Mode::Normal
                }
                InputResult::Cancel => Mode::Picker { rows, choice, filter, filtering, paste: None },
                InputResult::Continue => Mode::Picker { rows, choice, filter, filtering, paste: Some(input) },
            };
        }
        let visible = rows.iter().filter(|r| r.matches(filter.text())).count();
        // Typing a filter: arrows and Enter leave it, Esc clears it.
        if filtering {
            let last = visible.saturating_sub(1);
            return match key.code {
                KeyCode::Up => Mode::Picker { rows, choice: choice.saturating_sub(1), filter, filtering: false, paste: None },
                KeyCode::Down => Mode::Picker { rows, choice: (choice + 1).min(last), filter, filtering: false, paste: None },
                _ => match filter.handle_key(key) {
                    InputResult::Submit => Mode::Picker { rows, choice, filter, filtering: false, paste: None },
                    InputResult::Cancel => Mode::Picker { rows, choice: 0, filter: Input::default(), filtering: false, paste: None },
                    InputResult::Continue => Mode::Picker { rows, choice: 0, filter, filtering: true, paste: None },
                },
            };
        }
        let last = visible.saturating_sub(1);
        let choice = match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return Mode::Normal,
            KeyCode::Up | KeyCode::Char('k') => choice.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => (choice + 1).min(last),
            KeyCode::PageUp => choice.saturating_sub(10),
            KeyCode::PageDown => (choice + 10).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::Char('/') => return Mode::Picker { rows, choice, filter, filtering: true, paste: None },
            KeyCode::Char('p') => {
                return Mode::Picker { rows, choice, filter, filtering: false, paste: Some(Input::default()) };
            }
            KeyCode::Enter => {
                let Some(row) = rows.iter().filter(|r| r.matches(filter.text())).nth(choice) else {
                    return Mode::Picker { rows, choice, filter, filtering: false, paste: None };
                };
                if self.source.as_ref().is_some_and(|s| s.current() == Some(row.index)) {
                    return Mode::Normal;
                }
                self.message(format!("Switching to {}…", row.title));
                self.pending = Some(Pending::Select(row.index));
                return Mode::Normal;
            }
            _ => choice,
        };
        Mode::Picker { rows, choice, filter, filtering: false, paste: None }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) {
        self.status = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('q') => self.request_quit(),
            KeyCode::Char('w') if self.album.as_ref().is_some_and(|a| !a.warnings.is_empty()) => {
                self.mode = Mode::Warnings;
            }
            KeyCode::Char('r') if self.source.is_some() && !self.has_release() => self.ask_release(None),
            KeyCode::Char('r') if self.source.is_some() => self.open_picker(),
            KeyCode::Char('R') if self.has_release() => self.rematch(),
            KeyCode::Char('?') => self.mode = Mode::Help { offset: 0 },
            KeyCode::Char('m') if self.has_release() && self.focus == Focus::Files => self.open_track_picker(),
            KeyCode::Char('o') if self.has_release() => {
                let url = self.album.as_ref().map(|a| a.url.clone()).unwrap_or_default();
                match open_in_browser(&url) {
                    Ok(()) => self.notice(format!("Opened {url}")),
                    Err(err) => self.message(format!("Cannot open {url}: {err}")),
                }
            }
            KeyCode::Char('c') if ctrl => self.request_quit(),
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Files => Focus::Tags,
                    Focus::Tags => Focus::Files,
                }
            }
            KeyCode::Left | KeyCode::Char('h') => self.focus = Focus::Files,
            KeyCode::Right | KeyCode::Char('l') => self.focus = Focus::Tags,
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-1),
            KeyCode::PageDown => self.move_cursor(10),
            KeyCode::PageUp => self.move_cursor(-10),
            KeyCode::Home | KeyCode::Char('g') => self.move_cursor(isize::MIN),
            KeyCode::End | KeyCode::Char('G') => self.move_cursor(isize::MAX),
            KeyCode::Char(' ') if self.focus == Focus::Files => {
                self.toggle_selected();
                self.move_cursor(1);
            }
            KeyCode::Char('A') => self.toggle_select_all(),
            KeyCode::Esc => {
                self.selected.clear();
                self.clamp_tag_cursor();
            }
            KeyCode::Enter if self.focus == Focus::Files => self.focus = Focus::Tags,
            KeyCode::Enter | KeyCode::Char('e') if self.focus == Focus::Tags => {
                if let Some(row) = self.current_row() {
                    self.start_edit(row.name, false);
                }
            }
            KeyCode::Char('E') if self.focus == Focus::Tags => {
                if let Some(row) = self.current_row() {
                    self.start_edit(row.name, true);
                }
            }
            KeyCode::Char('a') | KeyCode::Char('+') => {
                if !self.files.is_empty() {
                    self.mode = Mode::AddField {
                        input: Input::default(),
                        choice: 0,
                        menu: true,
                    };
                }
            }
            // Removing and reverting act on the highlighted tag, so like
            // editing they only work when the tag pane has focus.
            KeyCode::Char('d') | KeyCode::Delete if self.focus == Focus::Tags => {
                if let Some(row) = self.current_row() {
                    self.remove_field(&row.name);
                }
            }
            KeyCode::Char('u') if self.focus == Focus::Tags => {
                if let Some(row) = self.current_row() {
                    self.revert_field(&row.name);
                }
            }
            KeyCode::Char('e' | 'E' | 'd' | 'u') | KeyCode::Delete => {
                self.notice("Switch to the tags (Tab) to edit them");
            }
            KeyCode::Char('s') => self.open_save(),
            _ => {}
        }
    }

    /// The tag changes of a file, named like in the tag panel.
    pub fn file_diff(&self, index: usize) -> Vec<DiffLine> {
        let file = &self.files[index];
        let mut lines = Vec::new();
        let mut seen = HashSet::new();
        let mut names: Vec<&str> = file
            .original
            .names()
            .chain(file.metadata.names())
            .filter(|n| seen.insert(*n))
            .collect();
        // In the tag panel's order: fields tuvok doesn't interpret last.
        names.sort_by_key(|name| (!tags::is_native(name), metadata::field_sort_key(name)));
        for name in names {
            let old = file.original.get(name);
            let new = file.metadata.get(name);
            if old == new {
                continue;
            }
            let native = tags::is_native(name);
            let field = |values: &[String]| DiffField {
                name: if native { name.to_string() } else { file.format.stored_name(name) },
                native,
                value: metadata::join_values(values),
            };
            if let Some(old) = old {
                lines.push(DiffLine::Removed(field(old)));
            }
            if let Some(new) = new {
                lines.push(DiffLine::Added(field(new)));
            }
        }
        lines
    }
}

/// Import mode sorts files by track, unmatched last.
pub fn sort_by_track(files: &mut [FileEntry]) {
    files.sort_by_key(|f| match &f.track {
        Some(t) => (0, t.disc, t.position),
        None => (1, 0, 0),
    });
}

/// Opens a URL with the desktop's default handler, without waiting for it.
fn open_in_browser(url: &str) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Fields edited in the multi-line editor by default.
fn is_multiline_field(name: &str) -> bool {
    name == "lyrics" || name.starts_with("lyrics:")
}

#[derive(Debug, PartialEq, Eq)]
pub enum DiffLine {
    Removed(DiffField),
    Added(DiffField),
}

/// A field in the save diff, named like in the tag panel.
#[derive(Debug, PartialEq, Eq)]
pub struct DiffField {
    pub name: String,
    pub native: bool,
    pub value: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_files_reads_completely_or_leniently() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/test.flac");
        let good = dir.path().join("good.flac");
        let bad = dir.path().join("bad.flac");
        std::fs::copy(&fixture, &good).unwrap();
        // A value that isn't valid UTF-8.
        let mut data = std::fs::read(&fixture).unwrap();
        let at = data.windows(16).position(|w| w == b"CUSTOMKEY=custom").unwrap();
        data[at + 10] = 0xff;
        std::fs::write(&bad, data).unwrap();
        let paths = [good.clone(), bad.clone()];

        let (files, errors) = load_files(&paths, false);
        assert_eq!(files.iter().map(|f| (&f.path, f.reading)).collect::<Vec<_>>(), [(&good, Reading::Complete)]);
        assert_eq!(errors.len(), 1);

        let (files, errors) = load_files(&paths, true);
        assert_eq!(
            files.iter().map(|f| (&f.path, f.reading)).collect::<Vec<_>>(),
            [(&good, Reading::Complete), (&bad, Reading::Lenient)]
        );
        assert!(errors.is_empty());
    }

    fn entry(name: &str, fields: &[(&str, &[&str])]) -> FileEntry {
        let mut metadata = Metadata::new();
        for (field, values) in fields {
            metadata.set(field, values.iter().map(|v| v.to_string()).collect());
        }
        FileEntry {
            path: PathBuf::from(name),
            display: name.to_string(),
            format: Format::Flac,
            reading: Reading::Complete,
            original: metadata.clone(),
            base: metadata.clone(),
            metadata,
            track: None,
            closest: None,
            copied: false,
            source: 0,
        }
    }

    fn app() -> App {
        App::new(vec![
            entry("1.flac", &[("title", &["One"]), ("album", &["Album"])]),
            entry("2.flac", &[("title", &["Two"]), ("album", &["Album"]), ("genre", &["Rock"])]),
        ])
    }

    fn row<'a>(rows: &'a [TagRow], name: &str) -> &'a TagRow {
        rows.iter().find(|r| r.name == name).unwrap()
    }

    #[test]
    fn rows_for_single_file() {
        let app = app();
        let rows = app.rows();
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["title", "album"]);
        assert_eq!(row(&rows, "title").value, RowValue::Same(vec!["One".into()]));
    }

    #[test]
    fn rows_for_selection() {
        let mut app = app();
        app.toggle_select_all();
        let rows = app.rows();
        assert_eq!(row(&rows, "album").value, RowValue::Same(vec!["Album".into()]));
        assert_eq!(row(&rows, "title").value, RowValue::Mixed(2));
        // present in one file only
        assert_eq!(row(&rows, "genre").value, RowValue::Mixed(2));
    }

    #[test]
    fn edit_applies_to_all_selected() {
        let mut app = app();
        app.toggle_select_all();
        app.set_field("genre", vec!["Jazz".into(), "Funk".into()]);
        for file in &app.files {
            assert_eq!(file.metadata.get("genre"), Some(&["Jazz".to_string(), "Funk".to_string()][..]));
        }
        assert!(row(&app.rows(), "genre").modified);
        assert_eq!(app.modified_count(), 2);
    }

    #[test]
    fn removed_field_stays_visible_and_can_be_reverted() {
        let mut app = app();
        app.remove_field("album");
        let rows = app.rows();
        let album = row(&rows, "album");
        assert_eq!(album.value, RowValue::Same(vec![]));
        assert!(album.modified);

        app.revert_field("album");
        assert!(!row(&app.rows(), "album").modified);
        assert_eq!(app.modified_count(), 0);
    }

    #[test]
    fn diff_lists_changes() {
        let mut app = app();
        app.set_field("title", vec!["Uno".into()]);
        assert_eq!(
            app.file_diff(0),
            vec![
                DiffLine::Removed(DiffField { name: "title".into(), native: true, value: "One".into() }),
                DiffLine::Added(DiffField { name: "title".into(), native: true, value: "Uno".into() }),
            ]
        );
    }

    #[test]
    fn diff_uses_stored_names() {
        let mut app = App::new(vec![entry("1.flac", &[("album_artist", &["X"])])]);
        app.files[0].metadata.remove("album_artist");
        assert_eq!(
            app.file_diff(0)[0],
            DiffLine::Removed(DiffField { name: "ALBUM_ARTIST".into(), native: false, value: "X".into() })
        );
    }

    #[test]
    fn lyrics_use_multiline_editor() {
        let mut app = app();
        app.start_edit("lyrics".into(), false);
        assert!(matches!(app.mode, Mode::EditText { .. }));
        app.start_edit("title".into(), false);
        assert!(matches!(app.mode, Mode::EditValue { .. }));
        app.start_edit("title".into(), true);
        assert!(matches!(app.mode, Mode::EditText { .. }));
    }

    #[test]
    fn empty_edit_of_mixed_field_keeps_values() {
        let mut app = app();
        app.toggle_select_all();
        app.commit_edit("title", true, vec![]);
        assert_eq!(app.modified_count(), 0);
        app.commit_edit("album", false, vec![]);
        assert_eq!(app.modified_count(), 2);
    }

    #[test]
    fn field_name_completion() {
        let mut app = app();
        app.files[0].metadata.set("musicbrainz_custom", vec!["x".into()]);
        let names = app.field_completions("musicbrainz_al");
        assert_eq!(names, ["musicbrainz_albumartistid", "musicbrainz_albumid"]);
        assert!(app.field_completions("musicbrainz_c").contains(&"musicbrainz_custom".to_string()));
        assert!(app.field_completions("").is_empty());

        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let adding = |text: &str| Mode::AddField {
            input: Input::new(text.into()),
            choice: 0,
            menu: true,
        };

        // Tab completes the highlighted name.
        app.mode = adding("musicbrainz_al");
        app.handle_key(KeyEvent::from(KeyCode::Down));
        app.handle_key(KeyEvent::from(KeyCode::Tab));
        let Mode::AddField { input, .. } = &app.mode else {
            panic!("not adding a field");
        };
        assert_eq!(input.text(), "musicbrainz_albumid");

        // Enter picks the highlighted name and moves on to the value.
        app.mode = adding("musicbrainz_al");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert!(matches!(&app.mode, Mode::EditValue { field, .. } if field == "musicbrainz_albumartistid"));

        // Esc closes the menu, then Enter uses the typed name.
        app.mode = adding("albumart");
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert!(matches!(&app.mode, Mode::EditValue { field, .. } if field == "albumart"));

        // Esc closes the list, moving the cursor doesn't reopen it.
        app.mode = adding("albumart");
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        app.handle_key(KeyEvent::from(KeyCode::Left));
        assert!(matches!(app.mode, Mode::AddField { menu: false, .. }));

        // An exact match comes first.
        app.files[0].metadata.set("comm", vec!["x".into()]);
        assert_eq!(app.field_completions("comm")[0], "comm");

        // Up wraps around, typing resets the highlight.
        app.mode = adding("musicbrainz_al");
        app.handle_key(KeyEvent::from(KeyCode::Up));
        assert!(matches!(app.mode, Mode::AddField { choice: 1, .. }));
        app.handle_key(key(KeyCode::Char('b')));
        assert!(matches!(app.mode, Mode::AddField { choice: 0, .. }));

        // Well-known fields first.
        assert_eq!(app.field_completions("ar")[0], "artist");

        // A second Esc cancels.
        app.mode = adding("albumart");
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn common_dir_of_paths() {
        let paths = [PathBuf::from("/a/b/c/1.flac"), PathBuf::from("/a/b/d/2.flac")];
        assert_eq!(common_dir(&paths), PathBuf::from("/a/b"));
    }

    #[test]
    fn switching_releases_keeps_user_changes() {
        let mut app = App::new(vec![entry("1.flac", &[("title", &["One"]), ("album", &["Old"]), ("genre", &["Rock"])])]);
        let file = &mut app.files[0];
        file.metadata.set("genre", vec!["Jazz".into()]);
        file.metadata.remove("title");
        file.metadata.set("mood", vec!["calm".into()]);
        let mut base = Metadata::new();
        base.set("title", vec!["Uno".into()]);
        base.set("album", vec!["New".into()]);
        base.set("genre", vec!["Rock".into()]);
        app.apply_update(AlbumUpdate {
            album: AlbumInfo::default(),
            files: vec![FileUpdate {
                source: 0,
                base: base.clone(),
                track: None,
                closest: None,
            }],
        });
        let file = &app.files[0];
        assert_eq!(file.base.get("album"), base.get("album"));
        assert_eq!(file.metadata.get("album"), Some(&["New".to_string()][..]));
        assert_eq!(file.metadata.get("genre"), Some(&["Jazz".to_string()][..]));
        assert_eq!(file.metadata.get("mood"), Some(&["calm".to_string()][..]));
        assert_eq!(file.metadata.get("title"), None);
    }

    /// `u` brings back the file's own value, which is then a choice the
    /// user made: it stays when switching to another release.
    #[test]
    fn reverted_fields_survive_switching() {
        let mut app = App::new(vec![entry("1.flac", &[("album", &["Mine"])])]);
        let file = &mut app.files[0];
        file.base.set("album", vec!["Release A".into()]);
        file.metadata.set("album", vec!["Release A".into()]);
        app.focus = Focus::Tags;
        app.revert_field("album");
        let mut base = Metadata::new();
        base.set("album", vec!["Release B".into()]);
        app.apply_update(AlbumUpdate {
            album: AlbumInfo::default(),
            files: vec![FileUpdate { source: 0, base, track: None, closest: None }],
        });
        assert_eq!(app.files[0].metadata.get("album"), Some(&["Mine".to_string()][..]));
    }

    #[test]
    fn inline_values_are_taken_as_typed() {
        let mut app = app();
        app.focus = Focus::Tags;
        app.start_edit("title".into(), false);
        let Mode::EditValue { mixed, .. } = app.mode else { panic!("not inline") };
        app.mode = Mode::EditValue { field: "title".into(), mixed, input: Input::new("AC; DC".into()) };
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.files[0].metadata.get("title"), Some(&["AC; DC".to_string()][..]));
    }

    #[test]
    fn several_values_open_the_list_editor() {
        let mut app = App::new(vec![entry("1.flac", &[("artists", &["A", "B"]), ("title", &["T"])])]);
        app.focus = Focus::Tags;
        app.start_edit("artists".into(), false);
        assert!(matches!(&app.mode, Mode::EditText { list: true, editor, .. } if editor.lines() == ["A", "B"]));
        let Mode::EditText { editor, .. } = &mut app.mode else { unreachable!() };
        editor.set_yank_text("\n\nC; D");
        editor.move_cursor(ratatui_textarea::CursorMove::Bottom);
        editor.move_cursor(ratatui_textarea::CursorMove::End);
        editor.paste();
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert_eq!(
            app.files[0].metadata.get("artists"),
            Some(&["A".to_string(), "B".to_string(), "C; D".to_string()][..])
        );
        // `E` gives the list editor for a single value too.
        app.start_edit("title".into(), true);
        assert!(matches!(&app.mode, Mode::EditText { list: true, .. }));
    }

    #[test]
    fn ctrl_n_adds_a_value() {
        let mut app = app();
        app.focus = Focus::Tags;
        app.start_edit("title".into(), false);
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::from(KeyCode::Char('X')));
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert_eq!(app.files[0].metadata.get("title"), Some(&["One".to_string(), "X".to_string()][..]));
    }

    /// Three tracks; file `f` is on track `on[f]`. Tags are the track title.
    /// Without `release`, no release has been chosen yet.
    struct FakeSource {
        on: Vec<Option<usize>>,
        release: bool,
    }

    impl FakeSource {
        fn label(t: usize) -> TrackLabel {
            TrackLabel { disc: 1, position: t as u32 + 1, title: format!("T{}", t + 1), quality: 3, signals: vec![] }
        }

        fn update(&self) -> AlbumUpdate {
            let files = self
                .on
                .iter()
                .enumerate()
                .map(|(f, t)| {
                    let mut base = Metadata::new();
                    if let Some(t) = t {
                        base.set("title", vec![format!("T{}", t + 1)]);
                    }
                    FileUpdate { source: f, base, track: t.map(Self::label), closest: None }
                })
                .collect();
            AlbumUpdate { album: AlbumInfo::default(), files }
        }
    }

    impl AlbumSource for FakeSource {
        fn candidates(&self) -> Vec<CandidateRow> {
            vec![]
        }
        fn current(&self) -> Option<usize> {
            self.release.then_some(0)
        }
        fn select(&mut self, _: usize) -> Result<AlbumUpdate> {
            Ok(self.update())
        }
        fn add(&mut self, _: &str) -> Result<Option<usize>> {
            Ok(None)
        }
        fn track_choices(&self, _: usize) -> Vec<TrackChoice> {
            (0..3)
                .map(|t| TrackChoice {
                    index: t,
                    label: Self::label(t),
                    length: None,
                    file: self.on.iter().position(|&o| o == Some(t)),
                    score: if t == 1 { 5.0 } else { 0.0 },
                })
                .collect()
        }
        fn rematch(&mut self) -> AlbumUpdate {
            self.on = vec![Some(2), Some(0), None];
            self.update()
        }
        fn assign(&mut self, file: usize, track: Option<usize>) -> AlbumUpdate {
            let old = self.on[file];
            if let Some(other) = self.on.iter().position(|&o| o.is_some() && o == track) {
                self.on[other] = old;
            }
            self.on[file] = track;
            self.update()
        }
    }

    /// Files loaded as a, b, c, on tracks 3, 1 and none.
    fn album_app() -> App {
        let mut files: Vec<FileEntry> = ["a.flac", "b.flac", "c.flac"].iter().map(|n| entry(n, &[])).collect();
        for (i, f) in files.iter_mut().enumerate() {
            f.source = i;
        }
        let source = FakeSource { on: vec![Some(2), Some(0), None], release: true };
        let update = source.update();
        let mut app = App::new(files);
        app.source = Some(Box::new(source));
        app.apply_update(update);
        app
    }

    fn order(app: &App) -> Vec<&str> {
        app.files.iter().map(|f| f.display.as_str()).collect()
    }

    #[test]
    fn updates_follow_files_not_positions() {
        let app = album_app();
        // Sorted by track: b (1), a (3), then the unmatched c.
        assert_eq!(order(&app), ["b.flac", "a.flac", "c.flac"]);
        assert_eq!(app.files[0].metadata.get("title"), Some(&["T1".to_string()][..]));
        assert_eq!(app.files[1].metadata.get("title"), Some(&["T3".to_string()][..]));
    }

    #[test]
    fn matching_by_hand_swaps_tracks() {
        let mut app = album_app();
        app.file_state.select(Some(1)); // a, on track 3
        app.selected.insert(2); // c
        app.handle_key(KeyEvent::from(KeyCode::Char('m')));
        let Mode::TrackPicker { cursor, .. } = &app.mode else { panic!("no picker") };
        assert_eq!(*cursor, 2);
        // a takes track 1, and b gets track 3.
        app.handle_key(KeyEvent::from(KeyCode::Home));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(order(&app), ["a.flac", "b.flac", "c.flac"]);
        assert_eq!(app.files[1].metadata.get("title"), Some(&["T3".to_string()][..]));
        // The cursor follows a, the selection stays on c.
        assert_eq!(app.cursor(), 0);
        assert_eq!(app.selected, BTreeSet::from([2]));
        assert_eq!(app.status.as_ref().unwrap().text, "Matched to 1 T1 · b.flac moved to 3 T3");

        // No track: the last row. Esc leaves things as they are.
        app.handle_key(KeyEvent::from(KeyCode::Char('m')));
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(order(&app), ["a.flac", "b.flac", "c.flac"]);
        app.handle_key(KeyEvent::from(KeyCode::Char('m')));
        app.handle_key(KeyEvent::from(KeyCode::End));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(order(&app), ["b.flac", "a.flac", "c.flac"]);
        assert!(app.files[1].track.is_none());
        assert_eq!(app.cursor(), 1);

        // An unmatched file starts on the track it fits best.
        app.handle_key(KeyEvent::from(KeyCode::Char('m')));
        let Mode::TrackPicker { cursor, .. } = &app.mode else { panic!("no picker") };
        assert_eq!(*cursor, 1);
        app.handle_key(KeyEvent::from(KeyCode::Esc));

        // R goes back to the automatic matches, keeping the cursor on a
        // and the selection on c.
        app.handle_key(KeyEvent::from(KeyCode::Char('R')));
        assert_eq!(order(&app), ["b.flac", "a.flac", "c.flac"]);
        assert_eq!(app.files[1].track.as_ref().map(|t| t.position), Some(3));
        assert_eq!(app.cursor(), 1);
        assert_eq!(app.selected, BTreeSet::from([2]));
    }

    #[test]
    fn without_a_release() {
        let files: Vec<FileEntry> = ["a.flac", "b.flac"].iter().map(|n| entry(n, &[])).collect();
        let mut app = App::new(files);
        app.source = Some(Box::new(FakeSource { on: vec![None, None], release: false }));
        // Matching and the release page need a release.
        for c in ['m', 'R', 'o'] {
            app.handle_key(KeyEvent::from(KeyCode::Char(c)));
            assert!(matches!(app.mode, Mode::Normal), "{c}");
            assert!(app.status.is_none(), "{c}");
        }
        // r asks for one, which can be pasted in one go.
        app.handle_key(KeyEvent::from(KeyCode::Char('r')));
        app.handle_paste("https://musicbrainz.org/release/x\n");
        let Mode::AskRelease { input, .. } = &app.mode else { panic!("not asking") };
        assert_eq!(input.text(), "https://musicbrainz.org/release/x");
        // Enter fetches it, after the screen says so.
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert!(matches!(app.pending, Some(Pending::Add(ref t)) if t == "https://musicbrainz.org/release/x"));
        // Without releases from tags, Tab does nothing; Esc goes to the files.
        app.ask_release(None);
        app.handle_key(KeyEvent::from(KeyCode::Tab));
        assert!(matches!(app.mode, Mode::AskRelease { .. }));
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn unmatched_files_are_not_saved() {
        // As if the matched files had been saved.
        let saved = || {
            let mut app = album_app();
            for f in &mut app.files {
                f.original = f.metadata.clone();
            }
            app
        };
        let mut app = saved();
        app.handle_key(KeyEvent::from(KeyCode::Char('q')));
        assert!(app.quit);
        // c is unmatched: its changes aren't saved or counted as modified,
        // but quitting warns that they're lost.
        let mut app = saved();
        app.files[2].metadata.set("title", vec!["Mine".into()]);
        assert!(app.plan().is_empty());
        assert_eq!(app.modified_count(), 0);
        app.handle_key(KeyEvent::from(KeyCode::Char('q')));
        assert!(matches!(app.mode, Mode::ConfirmQuit { saving: 0, ignored: 1 }));
        // A file edited and then left without a track is the same.
        let mut app = saved();
        app.files[1].metadata.set("title", vec!["Mine".into()]);
        app.assign_track(0, None, None);
        app.handle_key(KeyEvent::from(KeyCode::Char('q')));
        assert!(matches!(app.mode, Mode::ConfirmQuit { saving: 0, ignored: 1 }));
        // A matched file's changes are saved.
        let mut app = saved();
        app.files[0].metadata.set("title", vec!["Mine".into()]);
        assert_eq!(app.plan().len(), 1);
        app.handle_key(KeyEvent::from(KeyCode::Char('q')));
        assert!(matches!(app.mode, Mode::ConfirmQuit { saving: 1, ignored: 0 }));
        // Saving from there goes through the overview, and the run loop
        // then saves file by file.
        app.handle_key(KeyEvent::from(KeyCode::Char('s')));
        assert!(matches!(app.mode, Mode::ConfirmSave { .. }));
        app.handle_key(KeyEvent::from(KeyCode::Char('y')));
        assert!(matches!(&app.mode, Mode::Saving(s) if s.plans.len() == 1 && s.done == 0));
        // Keys don't stop it.
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert!(matches!(app.mode, Mode::Saving(_)));
    }

    #[test]
    fn save_step_leaves_other_modes_alone() {
        let mut app = album_app();
        app.files[0].metadata.set("title", vec!["Mine".into()]);
        app.handle_key(KeyEvent::from(KeyCode::Char('q')));
        assert!(!app.save_step());
        assert!(matches!(app.mode, Mode::ConfirmQuit { .. }));
        app.handle_key(KeyEvent::from(KeyCode::Char('y')));
        assert!(app.quit);
    }

    #[test]
    fn help_opens_and_closes() {
        let mut app = album_app();
        app.handle_key(KeyEvent::from(KeyCode::Char('?')));
        app.handle_key(KeyEvent::from(KeyCode::Char('j')));
        assert!(matches!(app.mode, Mode::Help { offset: 1 }));
        app.handle_key(KeyEvent::from(KeyCode::Char('q')));
        assert!(matches!(app.mode, Mode::Normal));
        assert!(!app.quit);
    }
}
