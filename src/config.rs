//! The configuration file, `$XDG_CONFIG_HOME/tuvok/config.toml` (by default
//! `~/.config/tuvok/config.toml`). A missing file means the defaults.
//!
//! ```toml
//! [acoustid]
//! user_key = "..."
//!
//! [files]
//! mode = "move"          # "off" (default), "rename", "move" or "copy"
//! library = "~/Music"    # where "move" and "copy" put files
//! naming = "$if2(%albumartist%,%artist%)/%album%/$num(%tracknumber%,2) %title%"
//!
//! [tags]
//! keep_unknown = false   # whether import keeps fields tuvok doesn't know
//! ```

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::naming::{self, Naming};

/// Overrides `acoustid.user_key`.
const USER_KEY_VAR: &str = "TUVOK_ACOUSTID_USER_KEY";

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub acoustid: AcoustId,
    pub files: Files,
    pub tags: Tags,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AcoustId {
    /// The user's API key from acoustid.org.
    pub user_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tags {
    /// Whether import keeps the fields tuvok doesn't interpret, like other
    /// taggers' leftovers. Files are then read completely or not at all,
    /// so that nothing else is lost either.
    pub keep_unknown: bool,
}

/// What happens to files when saving.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum FileMode {
    /// Files stay where they are.
    #[default]
    Off,
    /// Files are renamed in their folder, by the last part of the naming
    /// script.
    Rename,
    /// Files are moved into the library, by the whole naming script.
    Move,
    /// Files are copied into the library, by the whole naming script, and
    /// the copies get the tags; the originals stay as they are.
    Copy,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Files {
    pub mode: FileMode,
    /// The library folder, for `move` and `copy`.
    pub library: Option<PathBuf>,
    /// The naming script, in Picard's tagger script.
    #[serde(rename = "naming")]
    naming_script: String,
    #[serde(skip)]
    pub naming: Option<Naming>,
}

impl Default for Files {
    fn default() -> Self {
        Files {
            mode: FileMode::Off,
            library: None,
            naming_script: naming::DEFAULT_SCRIPT.to_string(),
            naming: None,
        }
    }
}

impl Config {
    /// How saving renames or moves files, unless it leaves them alone.
    pub fn file_naming(&self) -> Option<crate::edit::FileNaming> {
        if self.files.mode == FileMode::Off {
            return None;
        }
        Some(crate::edit::FileNaming {
            mode: self.files.mode,
            library: self.files.library.clone(),
            naming: self.files.naming.clone()?,
        })
    }
}

/// Where the configuration file is, if there's a home directory to put it in.
pub fn path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(dir.join("tuvok").join("config.toml"))
}

/// Loads the configuration file, with overrides from the environment.
pub fn load() -> Result<Config> {
    // No file is the same as an empty one.
    let mut config = match path() {
        Some(path) => match std::fs::read_to_string(&path) {
            Ok(text) => parse(&text).with_context(|| format!("invalid configuration in {}", path.display()))?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => parse("")?,
            Err(err) => return Err(err).with_context(|| format!("cannot read {}", path.display())),
        },
        None => parse("")?,
    };
    if let Some(key) = std::env::var(USER_KEY_VAR).ok().filter(|k| !k.is_empty()) {
        config.acoustid.user_key = Some(key);
    }
    Ok(config)
}

fn parse(text: &str) -> Result<Config> {
    let mut config: Config = toml::from_str(text)?;
    // An empty key is the same as none.
    config.acoustid.user_key = config.acoustid.user_key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    let files = &mut config.files;
    files.naming = Some(Naming::parse(&files.naming_script).context("files.naming")?);
    files.library = files.library.take().map(|l| expand_home(&l));
    if let Some(library) = &files.library
        && !library.is_absolute()
    {
        bail!("files.library must be an absolute path: {}", library.display());
    }
    files.check()?;
    Ok(config)
}

impl Files {
    /// Overrides from the command line. A relative library is taken from
    /// the current folder.
    pub fn override_with(&mut self, mode: Option<FileMode>, library: Option<PathBuf>) -> Result<()> {
        if let Some(library) = library {
            self.library = Some(std::path::absolute(&library).unwrap_or(library));
        }
        if let Some(mode) = mode {
            self.mode = mode;
        }
        self.check()
    }

    fn check(&self) -> Result<()> {
        if matches!(self.mode, FileMode::Move | FileMode::Copy) && self.library.is_none() {
            bail!(
                "moving or copying files needs a library folder: set files.library in the \
                 configuration or pass --library"
            );
        }
        Ok(())
    }
}

/// Expands a leading `~` to the home directory.
fn expand_home(path: &std::path::Path) -> PathBuf {
    match (path.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_keep_unknown() {
        assert!(!parse("").unwrap().tags.keep_unknown);
        assert!(parse("[tags]\nkeep_unknown = true\n").unwrap().tags.keep_unknown);
    }

    #[test]
    fn parses_user_key() {
        let config = parse("[acoustid]\nuser_key = \" abc \"\n").unwrap();
        assert_eq!(config.acoustid.user_key.as_deref(), Some("abc"));
        assert_eq!(parse("").unwrap().acoustid.user_key, None);
        assert_eq!(parse("[acoustid]\nuser_key = \"\"\n").unwrap().acoustid.user_key, None);
    }

    #[test]
    fn files() {
        let config = parse("").unwrap();
        assert_eq!(config.files.mode, FileMode::Off);
        assert!(config.files.naming.is_some());

        let library = if cfg!(windows) { "C:/music" } else { "/music" };
        let config =
            parse(&format!("[files]\nmode = \"move\"\nlibrary = \"{library}\"\nnaming = \"%title%\"\n")).unwrap();
        assert_eq!(config.files.mode, FileMode::Move);
        assert_eq!(config.files.library, Some(PathBuf::from(library)));

        let err = |text: &str| format!("{:#}", parse(text).unwrap_err());
        assert!(err("[files]\nmode = \"move\"\n").contains("needs a library folder"));
        assert!(err("[files]\nmode = \"copy\"\n").contains("needs a library folder"));

        let mut files = parse("").unwrap().files;
        assert!(files.override_with(Some(FileMode::Copy), None).is_err());
        let lib = if cfg!(windows) { "C:/lib" } else { "/lib" };
        files.override_with(Some(FileMode::Copy), Some(PathBuf::from(lib))).unwrap();
        assert_eq!((files.mode, files.library.as_deref()), (FileMode::Copy, Some(std::path::Path::new(lib))));
        assert!(err("[files]\nmode = \"link\"\n").contains("unknown variant"));
        assert!(err("[files]\nnaming = \"$foo()\"\n").contains("files.naming: 1:1: unknown function $foo"));
        assert!(err("[files]\nlibrary = \"music\"\n").contains("absolute"));
    }

    #[test]
    fn rejects_typos() {
        let err = format!("{:#}", parse("[acoustid]\nuserkey = \"abc\"\n").unwrap_err());
        assert!(err.contains("userkey"), "{err}");
    }
}
