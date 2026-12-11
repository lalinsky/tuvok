//! What saving does to each file: write its tags, and rename, move or copy
//! it.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use crate::config::FileMode;
use crate::naming::Naming;

use super::{App, FileEntry};

/// Saving under way, one file at a time.
#[derive(Default)]
pub struct Saving {
    pub plans: Vec<FilePlan>,
    /// How many of `plans` are done.
    pub done: usize,
    result: SaveResult,
    /// Folders files were moved out of, removed at the end if empty.
    left: Vec<PathBuf>,
}

/// How files are renamed, moved or copied when saving.
#[derive(Debug, Clone)]
pub struct FileNaming {
    pub mode: FileMode,
    /// Where `move` and `copy` put files.
    pub library: Option<PathBuf>,
    pub naming: Naming,
}

/// What saving does to one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePlan {
    /// Index into `App::files`.
    pub file: usize,
    /// How many fields change.
    pub changes: usize,
    /// Where the file goes, if it moves or is copied.
    pub target: Option<PathBuf>,
    /// Why it can't go there. A moved file keeps its new tags; a copy isn't
    /// made at all.
    pub problem: Option<String>,
}

/// What saving did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SaveResult {
    /// Files whose tags were written.
    pub tagged: usize,
    /// Files moved, renamed or copied.
    pub placed: usize,
    pub errors: Vec<String>,
}

impl FileEntry {
    fn changed_fields(&self) -> usize {
        let mut names: Vec<&str> = self.original.names().chain(self.metadata.names()).collect();
        names.sort_unstable();
        names.dedup();
        names.iter().filter(|n| self.original.get(n) != self.metadata.get(n)).count()
    }
}

impl App {
    /// Where a file goes when saved, if it moves or is copied.
    pub fn target(&self, index: usize) -> Option<PathBuf> {
        let naming = self.naming.as_ref()?;
        let file = &self.files[index];
        let mut hidden = vec![
            ("extension", file.path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()),
            ("filename", file.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()),
        ];
        if self.multiartist() {
            hidden.push(("multiartist", "1".into()));
        }
        if let Some(album) = &self.album {
            hidden.push(("releasecomment", album.release_comment.clone()));
        }
        let relative = naming.naming.relative_path(&file.metadata, &file.path, &hidden);
        let target = match naming.mode {
            FileMode::Off => return None,
            FileMode::Rename => file.path.with_file_name(relative.file_name()?),
            FileMode::Move | FileMode::Copy => naming.library.as_ref()?.join(relative),
        };
        (target != file.path).then_some(target)
    }

    /// Whether the tracks have more than one artist, for `%_multiartist%`
    /// in the naming script. Like Picard, but over the loaded files rather
    /// than the whole release.
    fn multiartist(&self) -> bool {
        let mut artists = self.files.iter().filter_map(|f| f.metadata.get("artist"));
        let first = artists.next();
        artists.any(|a| Some(a) != first)
    }

    /// Files saving leaves alone: in import mode, those matched to no
    /// track. Their tags would be a guess, and so would where they go.
    pub fn ignored(&self, index: usize) -> bool {
        self.source.is_some() && self.files[index].track.is_none()
    }

    /// Files saving leaves alone though the user edited them.
    pub fn ignored_edits(&self) -> usize {
        (0..self.files.len()).filter(|&i| self.ignored(i) && self.files[i].is_modified()).count()
    }

    /// The files saving changes: tags to write, files to place.
    pub fn plan(&self) -> Vec<FilePlan> {
        let mut plans: Vec<FilePlan> = (0..self.files.len())
            .filter(|&i| !self.ignored(i))
            .filter_map(|i| {
                let changes = self.files[i].changed_fields();
                let target = self.target(i);
                (changes > 0 || target.is_some()).then_some(FilePlan {
                    file: i,
                    changes,
                    target,
                    problem: None,
                })
            })
            .collect();

        // Two files can't go to the same place, also not to names differing
        // only in case, which are the same on some filesystems.
        let mut by_target: HashMap<String, Vec<usize>> = HashMap::new();
        for plan in &plans {
            if let Some(target) = &plan.target {
                by_target.entry(target.to_string_lossy().to_lowercase()).or_default().push(plan.file);
            }
        }
        for plan in &mut plans {
            let Some(target) = &plan.target else { continue };
            let path = &self.files[plan.file].path;
            let other = by_target[&target.to_string_lossy().to_lowercase()]
                .iter()
                .find(|&&j| j != plan.file);
            if let Some(&other) = other {
                plan.problem = Some(format!("{} goes to the same place", self.files[other].display));
            } else if target.exists() && !is_case_change(path, target) {
                // Also when it's another loaded file that moves away: that
                // would need ordering the moves.
                plan.problem = Some("a file with this name already exists".into());
            }
        }
        plans
    }

    /// Writes tags and moves, renames or copies files. Copies get the new
    /// tags and the originals stay as they were. All at once, for tests;
    /// the editor saves one file at a time.
    #[cfg(test)]
    pub fn save(&mut self) -> SaveResult {
        let mut saving = self.start_save();
        loop {
            if let Some(result) = self.save_next(&mut saving) {
                return result;
            }
        }
    }

    /// Starts saving, one file at a time with `save_next`, so progress can
    /// be shown in between.
    pub fn start_save(&self) -> Saving {
        Saving {
            plans: self.plan(),
            done: 0,
            result: SaveResult::default(),
            left: Vec::new(),
        }
    }

    /// Saves the next file, and when all are done, removes the folders
    /// they left empty and returns what saving did.
    pub fn save_next(&mut self, saving: &mut Saving) -> Option<SaveResult> {
        if let Some(plan) = saving.plans.get(saving.done) {
            self.save_file(plan, &mut saving.result, &mut saving.left);
            saving.done += 1;
            if saving.done < saving.plans.len() {
                return None;
            }
        }
        let mut left = std::mem::take(&mut saving.left);
        left.sort();
        left.dedup();
        let library = self.naming.as_ref().and_then(|n| n.library.clone());
        // Folders a copy left in the library are cleaned up within it.
        for dir in left {
            let root = match &library {
                Some(library) if dir.starts_with(library) => library,
                _ => &self.source_root,
            };
            remove_empty_dirs(&dir, root, library.as_deref());
        }
        Some(std::mem::take(&mut saving.result))
    }

    /// Writes one file's tags and places it, adding the folder a moved
    /// file left to `left`.
    fn save_file(&mut self, plan: &FilePlan, result: &mut SaveResult, left: &mut Vec<PathBuf>) {
        let (library, copy) = match &self.naming {
            Some(n) => (n.library.clone(), n.mode == FileMode::Copy),
            None => (None, false),
        };
        let file = &mut self.files[plan.file];
        // A copy saving made is moved when its name changes, so it
        // doesn't leave a stale copy behind.
        let copy = copy && !file.copied;
        let target = match (&plan.target, &plan.problem) {
            (Some(_), Some(problem)) if copy => {
                result.errors.push(format!("{}: not copied, {problem}", file.display));
                return;
            }
            (Some(_), Some(problem)) => {
                result.errors.push(format!("{}: not moved, {problem}", file.display));
                None
            }
            (target, _) => target.clone(),
        };
        // A copy is made first and gets the tags; the original is left
        // alone.
        if copy && let Some(target) = &target {
            if let Err(err) = place(&file.path, target, true) {
                result.errors.push(format!("{}: cannot copy to {}: {err}", file.display, target.display()));
                return;
            }
            file.display = display_after_move(file, target, library.as_deref());
            file.path = target.clone();
            file.copied = true;
            result.placed += 1;
        }
        if plan.changes > 0 {
            if let Err(err) = crate::formats::save(&file.path, file.format, &file.original, &file.metadata) {
                result.errors.push(format!("{err:#}"));
                return;
            }
            file.original = file.metadata.clone();
            result.tagged += 1;
        }
        if !copy && let Some(target) = target {
            match place(&file.path, &target, false) {
                Ok(()) => {
                    if let Some(dir) = file.path.parent() {
                        left.push(dir.to_path_buf());
                    }
                    file.display = display_after_move(file, &target, library.as_deref());
                    file.path = target;
                    result.placed += 1;
                }
                Err(err) => {
                    result.errors.push(format!("{}: cannot move to {}: {err}", file.display, target.display()))
                }
            }
        }
    }
}

/// How a moved file is shown: with the new name in the same folder as
/// before, or by its path in the library.
fn display_after_move(file: &FileEntry, target: &Path, library: Option<&Path>) -> String {
    if let Some(relative) = library.and_then(|l| target.strip_prefix(l).ok()) {
        relative.display().to_string()
    } else if file.path.parent() == target.parent() {
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match file.display.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{name}"),
            None => name,
        }
    } else {
        target.display().to_string()
    }
}

/// Whether `to` is `from` under a name differing only in case, on a
/// filesystem that ignores case. A hard link to the same file under another
/// name is not.
fn is_case_change(from: &Path, to: &Path) -> bool {
    from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase() && same_file(from, to)
}

#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (a.metadata(), b.metadata()) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_file(a: &Path, b: &Path) -> bool {
    a == b
}

fn exists_error() -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, "a file with this name already exists")
}

/// Moves or copies a file to `to`, creating folders as needed, and never
/// replacing another file. A move is a hard link and removing the old
/// name, or across filesystems a copy. A copy is written under a temporary
/// name, synced to disk and then linked in place, so a failure never
/// leaves a partial file under the real name. On failure, folders created
/// for it are removed again.
fn place(from: &Path, to: &Path, copy: bool) -> io::Result<()> {
    let dir = to.parent().ok_or_else(|| io::Error::other("no folder"))?;
    let existing = dir.ancestors().find(|d| d.exists()).map(Path::to_path_buf);
    fs::create_dir_all(dir)?;
    let result = if copy { copy_file(from, to) } else { move_file(from, to) };
    if result.is_err() {
        // Only the folders made here, and only while they're empty.
        for d in dir.ancestors().take_while(|d| Some(*d) != existing.as_deref()) {
            if fs::remove_dir(d).is_err() {
                break;
            }
        }
    }
    result
}

fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    // Only the case changes: a rename of the same file.
    if is_case_change(from, to) {
        return fs::rename(from, to);
    }
    match fs::hard_link(from, to) {
        Ok(()) => remove_or_undo(from, to),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(exists_error()),
        // Across filesystems, or where hard links aren't supported.
        Err(_) => {
            copy_file(from, to)?;
            // The new name must be on disk before the old one goes.
            sync_dir(to);
            remove_or_undo(from, to)
        }
    }
}

/// Removes the old name of a moved file, or the new one if that fails, so
/// the file isn't left in both places.
fn remove_or_undo(from: &Path, to: &Path) -> io::Result<()> {
    fs::remove_file(from).inspect_err(|_| {
        let _ = fs::remove_file(to);
    })
}

/// Makes a folder's entries durable, where the platform allows.
fn sync_dir(path: &Path) {
    if let Some(dir) = path.parent()
        && let Ok(dir) = File::open(dir)
    {
        let _ = dir.sync_all();
    }
}

fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    // A short name, so it fits wherever the real name does.
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = to.with_file_name(format!(".tuvok-{}-{n}.tmp", std::process::id()));
    let mut out = File::options().write(true).create_new(true).open(&temp)?;
    // From here on the temporary file is ours to remove.
    let mut write = || -> io::Result<()> {
        io::copy(&mut File::open(from)?, &mut out)?;
        // The copy gets tags written to it, also from a read-only original.
        let mut permissions = fs::metadata(from)?.permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(permissions.mode() | 0o200);
        }
        #[cfg(not(unix))]
        permissions.set_readonly(false);
        out.set_permissions(permissions)?;
        out.sync_all()?;
        match fs::hard_link(&temp, to) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(exists_error()),
            // Without hard links, a rename after checking is the best there is.
            Err(_) if to.exists() => Err(exists_error()),
            Err(_) => fs::rename(&temp, to),
        }
    };
    let result = write();
    let _ = fs::remove_file(&temp);
    result
}

/// Files that don't keep a folder from counting as empty.
const JUNK_FILES: &[&str] = &[".DS_Store", "Thumbs.db", "desktop.ini"];

/// Removes `dir` if it's empty, and then its parents while they are, but
/// only within `root`, and never the library itself.
fn remove_empty_dirs(dir: &Path, root: &Path, library: Option<&Path>) {
    let mut dir = Some(dir);
    while let Some(d) = dir {
        if !d.starts_with(root) || Some(d) == library || !is_empty_dir(d) {
            break;
        }
        for junk in JUNK_FILES {
            let _ = fs::remove_file(d.join(junk));
        }
        if fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

fn is_empty_dir(dir: &Path) -> bool {
    match fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .all(|e| JUNK_FILES.iter().any(|j| e.file_name() == *j)),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::Metadata;

    fn entry(path: &Path, title: &str) -> FileEntry {
        let mut metadata = Metadata::new();
        metadata.set("title", vec![title.into()]);
        FileEntry {
            path: path.to_path_buf(),
            display: path.file_name().unwrap().to_string_lossy().into_owned(),
            format: crate::formats::Format::Flac,
            original: metadata.clone(),
            base: metadata.clone(),
            metadata,
            track: None,
            closest: None,
            copied: false,
            source: 0,
        }
    }

    fn naming(mode: FileMode, library: Option<&Path>, script: &str) -> FileNaming {
        FileNaming {
            mode,
            library: library.map(Path::to_path_buf),
            naming: Naming::parse(script).unwrap(),
        }
    }

    #[test]
    fn plans_renames_and_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.flac");
        let b = dir.path().join("b.flac");
        let c = dir.path().join("c.flac");
        for p in [&a, &b, &c] {
            std::fs::write(p, "").unwrap();
        }
        std::fs::write(dir.path().join("Taken.flac"), "").unwrap();
        let mut app = App::new(vec![entry(&a, "Same"), entry(&b, "Same"), entry(&c, "Taken")]);
        app.naming = Some(naming(FileMode::Rename, None, "%title%"));
        let plans = app.plan();
        assert_eq!(plans.len(), 3);
        assert_eq!(plans[0].target, Some(dir.path().join("Same.flac")));
        assert_eq!(plans[0].problem.as_deref(), Some("b.flac goes to the same place"));
        assert_eq!(plans[2].problem.as_deref(), Some("a file with this name already exists"));
        assert_eq!(plans[0].changes, 0);

        // A file already where it belongs isn't in the plan.
        let mut app = App::new(vec![entry(&dir.path().join("Taken.flac"), "Taken")]);
        app.naming = Some(naming(FileMode::Rename, None, "%title%"));
        assert!(app.plan().is_empty());
    }

    #[test]
    fn moves_files_and_removes_empty_folders() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("in/album");
        std::fs::create_dir_all(&source).unwrap();
        let file = source.join("01.flac");
        std::fs::write(&file, "audio").unwrap();
        let library = dir.path().join("library");
        let mut app = App::new(vec![entry(&file, "Song")]);
        app.naming = Some(naming(FileMode::Move, Some(&library), "Artist/Album/%title%"));
        let result = app.save();
        assert_eq!(result, SaveResult { tagged: 0, placed: 1, errors: vec![] });
        let target = library.join("Artist/Album/Song.flac");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "audio");
        assert_eq!(app.files[0].path, target);
        assert_eq!(app.files[0].display, "Artist/Album/Song.flac");
        // The emptied album folder goes, but nothing above it.
        assert!(!source.exists());
        assert!(dir.path().join("in").exists());
        assert!(app.plan().is_empty());
    }

    #[test]
    fn copies_leave_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("in/01.flac");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "audio").unwrap();
        let library = dir.path().join("library");
        let mut app = App::new(vec![entry(&file, "Song")]);
        app.naming = Some(naming(FileMode::Copy, Some(&library), "%title%"));
        let result = app.save();
        assert_eq!(result, SaveResult { tagged: 0, placed: 1, errors: vec![] });
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "audio");
        assert_eq!(std::fs::read_to_string(library.join("Song.flac")).unwrap(), "audio");
        assert_eq!(app.files[0].path, library.join("Song.flac"));
        // No temporary file is left.
        assert_eq!(std::fs::read_dir(&library).unwrap().count(), 1);
    }

    #[test]
    fn saves_one_file_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<_> = ["a", "b"].iter().map(|n| dir.path().join(format!("in/{n}.flac"))).collect();
        std::fs::create_dir_all(dir.path().join("in")).unwrap();
        for file in &files {
            std::fs::write(file, "audio").unwrap();
        }
        let library = dir.path().join("library");
        let mut app = App::new(vec![entry(&files[0], "A"), entry(&files[1], "B")]);
        app.naming = Some(naming(FileMode::Copy, Some(&library), "%title%"));
        let mut saving = app.start_save();
        assert_eq!(saving.plans.len(), 2);
        assert_eq!(app.save_next(&mut saving), None);
        assert_eq!(saving.done, 1);
        assert!(library.join("A.flac").exists() && !library.join("B.flac").exists());
        let result = app.save_next(&mut saving);
        assert_eq!(result, Some(SaveResult { tagged: 0, placed: 2, errors: vec![] }));

        // With nothing to save, it's done at once.
        let mut saving = app.start_save();
        assert_eq!(app.save_next(&mut saving), Some(SaveResult::default()));
    }

    #[test]
    fn never_replaces_files() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        for copy in [false, true] {
            let err = place(&a, &b, copy).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(std::fs::read_to_string(&a).unwrap(), "a");
            assert_eq!(std::fs::read_to_string(&b).unwrap(), "b");
        }
    }

    #[cfg(unix)]
    #[test]
    fn copies_of_read_only_files_can_be_tagged() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("01.flac");
        std::fs::write(&file, "audio").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        let copy = dir.path().join("lib/01.flac");
        place(&file, &copy, true).unwrap();
        assert_eq!(std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o644);
    }

    #[test]
    fn saving_a_copy_again_moves_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("in/01.flac");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "audio").unwrap();
        let library = dir.path().join("library");
        let mut app = App::new(vec![entry(&file, "Song")]);
        app.naming = Some(naming(FileMode::Copy, Some(&library), "%title%/%title%"));
        app.save();
        app.files[0].metadata.set("title", vec!["Other".into()]);
        app.files[0].original.set("title", vec!["Other".into()]);
        let result = app.save();
        assert_eq!(result.errors, Vec::<String>::new());
        let names: Vec<_> = std::fs::read_dir(&library).unwrap().map(|e| e.unwrap().file_name()).collect();
        // Moved, and the emptied "Song" folder is gone; the original stays.
        assert_eq!(names, ["Other"]);
        assert!(library.join("Other/Other.flac").exists());
        assert!(file.exists());
    }

    #[test]
    fn cleanup_stops_where_the_files_came_from() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        let (a, b) = (downloads.join("album/a.flac"), downloads.join("album/b.flac"));
        std::fs::create_dir_all(a.parent().unwrap()).unwrap();
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        // b can't move at first: its place is taken.
        let library = dir.path().join("library");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::write(library.join("B.flac"), "taken").unwrap();
        let mut app = App::new(vec![entry(&a, "A"), entry(&b, "B")]);
        app.naming = Some(naming(FileMode::Move, Some(&library), "%title%"));
        app.save();
        std::fs::remove_file(library.join("B.flac")).unwrap();
        // Saving again must not remove "downloads", though the files are
        // now spread over the library and the album folder.
        let result = app.save();
        assert_eq!(result.errors, Vec::<String>::new());
        assert!(!downloads.join("album").exists());
        assert!(downloads.exists());
    }
}
