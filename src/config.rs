//! The configuration file, `$XDG_CONFIG_HOME/tuvok/config.toml` (by default
//! `~/.config/tuvok/config.toml`). A missing file means the defaults.
//!
//! ```toml
//! [acoustid]
//! user_key = "..."
//! ```

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::Deserialize;

/// Overrides `acoustid.user_key`.
const USER_KEY_VAR: &str = "TUVOK_ACOUSTID_USER_KEY";

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub acoustid: AcoustId,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AcoustId {
    /// The user's API key from acoustid.org.
    pub user_key: Option<String>,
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
    let mut config = match path() {
        Some(path) => match std::fs::read_to_string(&path) {
            Ok(text) => parse(&text).with_context(|| format!("invalid configuration in {}", path.display()))?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(err) => return Err(err).with_context(|| format!("cannot read {}", path.display())),
        },
        None => Config::default(),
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
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_user_key() {
        let config = parse("[acoustid]\nuser_key = \" abc \"\n").unwrap();
        assert_eq!(config.acoustid.user_key.as_deref(), Some("abc"));
        assert_eq!(parse("").unwrap().acoustid.user_key, None);
        assert_eq!(parse("[acoustid]\nuser_key = \"\"\n").unwrap().acoustid.user_key, None);
    }

    #[test]
    fn rejects_typos() {
        let err = format!("{:#}", parse("[acoustid]\nuserkey = \"abc\"\n").unwrap_err());
        assert!(err.contains("userkey"), "{err}");
    }
}
