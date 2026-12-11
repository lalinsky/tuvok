//! Writing files so that a failure never leaves a partial file behind.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A name for a temporary file next to `path`. It's short, so it fits
/// wherever the real name does, and unique within this process.
pub fn temp_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(".tuvok-{}-{n}.tmp", std::process::id()))
}

/// Makes the entries of the folder `path` is in durable, where the
/// platform allows.
pub fn sync_dir(path: &Path) {
    if let Some(dir) = path.parent()
        && let Ok(dir) = File::open(dir)
    {
        let _ = dir.sync_all();
    }
}

/// Changes a file by changing a copy of it and putting the copy in its
/// place. `change` gets the path of the copy. The file is replaced only
/// once the copy is complete and on disk, so a failure or a crash leaves
/// either the old file or the new one, never a partial one. Other hard
/// links to the file keep the old contents. A symlink is followed, and the
/// file it points to is replaced. The mode, group and, where allowed, the
/// owner are kept; extended attributes and ACLs are not.
///
/// The copy is made in the file's folder, so that must be writable.
pub fn replace<E>(path: &Path, change: impl FnOnce(&Path) -> Result<(), E>) -> Result<(), E>
where
    E: From<io::Error>,
{
    let path = fs::canonicalize(path)?;
    // A file we may not change stays unchanged, though the folder would
    // let us replace it.
    drop(File::options().write(true).open(&path)?);
    let metadata = fs::metadata(&path)?;
    let temp = temp_path(&path);
    let mut out = File::options().write(true).create_new(true).open(&temp).map_err(|err| {
        let folder = path.parent().unwrap_or(&path).display();
        io::Error::new(err.kind(), format!("cannot make a copy in {folder}: {err}"))
    })?;
    // From here on the temporary file is ours to remove.
    let result = (|| {
        io::copy(&mut File::open(&path)?, &mut out)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, fchown};
            // The owner and group, or only the group where we may not give
            // the file to its owner.
            if fchown(&out, Some(metadata.uid()), Some(metadata.gid())).is_err() {
                let _ = fchown(&out, None, Some(metadata.gid()));
            }
        }
        change(&temp)?;
        // Only after the change: the mode may not let us write, e.g. when
        // the group can but the owner can't.
        out.set_permissions(metadata.permissions())?;
        out.sync_all()?;
        fs::rename(&temp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    sync_dir(&path);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_changes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        fs::write(&path, "old").unwrap();
        replace(&path, |temp| -> io::Result<()> {
            assert_eq!(fs::read_to_string(temp)?, "old");
            fs::write(temp, "new")
        })
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn failed_replace_leaves_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        fs::write(&path, "old").unwrap();
        let result = replace(&path, |temp| {
            fs::write(temp, "partial")?;
            Err(io::Error::other("failed"))
        });
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn replace_breaks_hard_links_and_follows_symlinks() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        let other = dir.path().join("b");
        let link = dir.path().join("c");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        fs::hard_link(&path, &other).unwrap();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        replace(&link, |temp| fs::write(temp, "new")).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(fs::read_to_string(&other).unwrap(), "old");
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
    }

    #[cfg(unix)]
    #[test]
    fn replace_refuses_a_read_only_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        // Root may write anyway.
        if File::options().write(true).open(&path).is_ok() {
            return;
        }
        assert!(replace(&path, |temp| fs::write(temp, "new")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
