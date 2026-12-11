//! File naming: where a file goes, from a tagger script and its tags.
//!
//! This follows MusicBrainz Picard (`picard/file.py`,
//! `picard/util/scripttofilename.py`, `picard/util/filenaming.py`) with its
//! Windows compatibility option on, which is Picard's default.

use std::path::{Path, PathBuf};

use crate::metadata::Metadata;
use crate::script::{ParseError, Script};

/// Picard's default file naming script.
pub const DEFAULT_SCRIPT: &str = "$if2(%albumartist%,%artist%)/
$if(%albumartist%,%album%/,)
$if($gt(%totaldiscs%,1),$if($gt(%totaldiscs%,9),$num(%discnumber%,2),%discnumber%)-,)\
$if($and(%albumartist%,%tracknumber%),$num(%tracknumber%,2) ,)\
$if(%_multiartist%,%artist% - ,)\
%title%";

/// Longest file or directory name, in bytes.
const MAX_NAME_BYTES: usize = 255;

/// Characters Windows doesn't allow in names.
const WINDOWS_INCOMPATIBLE: &[char] = &['"', '*', ':', '<', '>', '?', '|'];

const WINDOWS_FORBIDDEN_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹",
    "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];

#[derive(Debug, Clone)]
pub struct Naming {
    script: Script,
}

impl Naming {
    /// Like Picard, tabs and line breaks in the script are ignored, so it
    /// can be spread over several lines.
    pub fn parse(text: &str) -> Result<Naming, ParseError> {
        let text: String = text.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
        Ok(Naming {
            script: Script::parse(&text)?,
        })
    }

    /// The path the script gives for a file, relative to where it goes,
    /// with the file's extension. `hidden` are the hidden variables, like
    /// `("multiartist", "1")` for `%_multiartist%`.
    pub fn relative_path(&self, metadata: &Metadata, path: &Path, hidden: &[(&str, String)]) -> PathBuf {
        // Values can't add directories.
        let mut context = Metadata::new();
        for (name, values) in metadata.iter() {
            context.set(name, values.iter().map(|v| v.replace(['/', '\\'], "_")).collect());
        }
        for (name, value) in hidden {
            if !value.is_empty() {
                context.set(&format!("~{name}"), vec![value.replace(['/', '\\'], "_")]);
            }
        }
        // Control characters, line breaks included, have no place in names.
        let name: String = self
            .script
            .eval(&mut context)
            .chars()
            .filter(|&c| c != '\0' && c != '\u{200b}')
            .map(|c| if WINDOWS_INCOMPATIBLE.contains(&c) || c.is_control() { '_' } else { c })
            .collect();
        let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        // With no name, the file keeps its own.
        let no_name = name.trim_end().ends_with('/');
        let mut parts: Vec<&str> = name.split('/').map(str::trim).filter(|p| !p.is_empty()).collect();
        if no_name || parts.is_empty() {
            parts.push(&stem);
        }
        let mut out = PathBuf::new();
        for (i, part) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            let suffix = if last && !extension.is_empty() { format!(".{extension}") } else { String::new() };
            // Cut first, so cleaning up also covers the end of a cut name.
            let part = shorten(part, MAX_NAME_BYTES - suffix.len());
            out.push(safe_name(&format!("{part}{suffix}")));
        }
        out
    }
}

/// Makes a file or directory name safe: no leading dot (hidden on Unix), no
/// trailing dot and no reserved device names (both not allowed on Windows).
fn safe_name(name: &str) -> String {
    let mut name = name.to_string();
    if name.starts_with('.') {
        name.replace_range(..1, "_");
    }
    if name.ends_with('.') {
        name.pop();
        name.push('_');
    }
    let stem = name.split('.').next().unwrap_or("");
    if WINDOWS_FORBIDDEN_NAMES.iter().any(|n| n.eq_ignore_ascii_case(stem)) {
        name.insert(stem.len(), '_');
    }
    name
}

/// Cuts a name to at most `max` bytes, at a character boundary.
fn shorten(name: &str, max: usize) -> String {
    let mut end = name.len().min(max);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(fields: &[(&str, &[&str])]) -> Metadata {
        let mut m = Metadata::new();
        for (name, values) in fields {
            m.set(name, values.iter().map(|v| v.to_string()).collect());
        }
        m
    }

    fn hidden(multiartist: bool) -> Vec<(&'static str, String)> {
        if multiartist { vec![("multiartist", "1".into())] } else { vec![] }
    }

    fn path(script: &str, fields: &[(&str, &[&str])], multiartist: bool) -> String {
        let naming = Naming::parse(script).unwrap();
        let file = Path::new("/music/in/01 Track.FLAC");
        let path = naming.relative_path(&metadata(fields), file, &hidden(multiartist));
        // With `/` between names, also on Windows.
        path.iter().map(|name| name.to_string_lossy()).collect::<Vec<_>>().join("/")
    }

    #[test]
    fn default_script() {
        let album: &[(&str, &[&str])] = &[
            ("albumartist", &["The Prodigy"]),
            ("artist", &["The Prodigy"]),
            ("album", &["The Fat of the Land"]),
            ("tracknumber", &["1"]),
            ("discnumber", &["1"]),
            ("totaldiscs", &["1"]),
            ("title", &["Smack My Bitch Up"]),
        ];
        assert_eq!(path(DEFAULT_SCRIPT, album, false), "The Prodigy/The Fat of the Land/01 Smack My Bitch Up.flac");

        let various: &[(&str, &[&str])] = &[
            ("albumartist", &["Various Artists"]),
            ("artist", &["Orbital"]),
            ("album", &["Box: Set"]),
            ("tracknumber", &["3"]),
            ("discnumber", &["2"]),
            ("totaldiscs", &["12"]),
            ("title", &["Halcyon / On"]),
        ];
        assert_eq!(path(DEFAULT_SCRIPT, various, true), "Various Artists/Box_ Set/02-03 Orbital - Halcyon _ On.flac");
    }

    #[test]
    fn unsafe_names() {
        assert_eq!(path("%title%", &[("title", &["..hidden"])], false), "_.hidden.flac");
        assert_eq!(path("../x/con/%title%", &[("title", &["T."])], false), "__/x/con_/T..flac");
        assert_eq!(path(" a /  / b ", &[], false), "a/b.flac");
        // Like Picard, only the end of the whole name is cleaned up, so a
        // title ending in dots keeps them before the extension.
        assert_eq!(path("%title%", &[("title", &["Wait..."])], false), "Wait....flac");
        assert_eq!(path("%title%", &[("title", &["a\nb\tc"])], false), "a_b_c.flac");
        // No name keeps the file's own.
        assert_eq!(path("dir/%title%", &[], false), "dir/01 Track.flac");
        assert_eq!(path("%title%", &[("title", &["  "])], false), "01 Track.flac");
        let long = "é".repeat(200);
        let name = path("%title%", &[("title", &[&long])], false);
        assert_eq!(name.len(), MAX_NAME_BYTES);
        assert!(name.ends_with(".flac"));
    }
}
