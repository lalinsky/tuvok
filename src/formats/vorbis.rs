//! Vorbis comments (FLAC, Ogg Vorbis, Opus).
//!
//! The mapping follows MusicBrainz Picard (`picard/formats/vorbis.py`).

use crate::metadata::Metadata;

/// Vorbis keys (lowercase) whose internal name differs.
const TRANSLATE: &[(&str, &str)] = &[
    ("movement", "movementnumber"),
    ("movementname", "movement"),
    ("musicbrainz_releasetrackid", "musicbrainz_trackid"),
    ("musicbrainz_trackid", "musicbrainz_recordingid"),
];

/// Keys that are not part of the editable metadata but are kept as they are
/// when saving.
const PRESERVED: &[&str] = &[
    "coverart",
    "metadata_block_picture",
    "waveformatextensible_channel_mask",
];

pub fn is_preserved(key: &str) -> bool {
    PRESERVED.iter().any(|k| key.eq_ignore_ascii_case(k))
}

/// Converts Vorbis comment items into metadata.
pub fn from_items<'a>(items: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> Metadata {
    let has_key = |key: &str| items.clone().any(|(k, _)| k.eq_ignore_ascii_case(key));
    let has_totaltracks = has_key("totaltracks");
    let has_totaldiscs = has_key("totaldiscs");

    let mut metadata = Metadata::new();
    for (key, value) in items {
        let key = key.to_ascii_lowercase();
        if is_preserved(&key) {
            continue;
        }
        let mut value = value.trim_end_matches('\0').to_string();
        let name = match key.as_str() {
            "performer" | "comment" => {
                // "PERFORMER=Joe Barr (Piano)" => "performer:Piano=Joe Barr"
                let (rest, description) = split_description(&value);
                let name = if description.is_empty() {
                    key.clone()
                } else {
                    format!("{key}:{description}")
                };
                value = rest.to_string();
                name
            }
            "fingerprint" if value.starts_with("MusicMagic Fingerprint") => {
                value = value["MusicMagic Fingerprint".len()..].to_string();
                "musicip_fingerprint".to_string()
            }
            "unsyncedlyrics" => "lyrics".to_string(),
            k if k.starts_with("unsyncedlyrics:") => format!("lyrics{}", &k["unsyncedlyrics".len()..]),
            "tracktotal" => {
                if has_totaltracks {
                    continue;
                }
                "totaltracks".to_string()
            }
            "disctotal" => {
                if has_totaldiscs {
                    continue;
                }
                "totaldiscs".to_string()
            }
            k => translate(k).unwrap_or(k).to_string(),
        };
        metadata.add(&name, value);
    }
    metadata
}

/// Converts metadata into Vorbis comment items.
pub fn to_items(metadata: &Metadata) -> Vec<(String, String)> {
    let mut items = Vec::new();
    for (name, values) in metadata.iter() {
        for value in values {
            let mut value = value.trim_end_matches('\0').to_string();
            let key = if name.starts_with("lyrics:") {
                "lyrics".to_string()
            } else if let Some((key @ ("performer" | "comment"), description)) = name.split_once(':') {
                // "performer:Piano=Joe Barr" => "PERFORMER=Joe Barr (Piano)"
                if !description.is_empty() {
                    value = format!("{value} ({description})");
                }
                key.to_string()
            } else if name == "musicip_fingerprint" {
                value = format!("MusicMagic Fingerprint{value}");
                "fingerprint".to_string()
            } else {
                rtranslate(name).unwrap_or(name).to_string()
            };
            items.push((key.to_ascii_uppercase(), value));
        }
    }

    // Picard writes both TOTALTRACKS and TRACKTOTAL (and the same for discs).
    for (name, key) in [("totaltracks", "TRACKTOTAL"), ("totaldiscs", "DISCTOTAL")] {
        if let Some(values) = metadata.get(name) {
            for value in values {
                items.push((key.to_string(), value.clone()));
            }
        }
    }
    items
}

fn translate(key: &str) -> Option<&'static str> {
    TRANSLATE.iter().find(|(k, _)| *k == key).map(|(_, n)| *n)
}

fn rtranslate(name: &str) -> Option<&'static str> {
    TRANSLATE.iter().find(|(_, n)| *n == name).map(|(k, _)| *k)
}

/// Splits a trailing parenthesized description off a value, respecting
/// nested parentheses: "Joe Barr (Piano)" => ("Joe Barr", "Piano").
fn split_description(value: &str) -> (&str, &str) {
    if !value.ends_with(')') {
        return (value, "");
    }
    let bytes = value.as_bytes();
    let mut depth = 1;
    let mut i = bytes.len() - 1;
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    if depth != 0 || i == 0 {
        return (value, "");
    }
    // Picard drops the single character before the opening parenthesis,
    // normally the separating space.
    let rest = &value[..i];
    let rest = rest.strip_suffix(' ').unwrap_or(rest);
    (rest, &value[i + 1..value.len() - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(items: &[(&str, &str)]) -> Metadata {
        from_items(items.iter().copied())
    }

    fn values<'a>(m: &'a Metadata, name: &str) -> Vec<&'a str> {
        m.get(name)
            .map(|v| v.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    #[test]
    fn basic_keys_are_lowercased() {
        let m = load(&[("TITLE", "Airbag"), ("Artist", "Radiohead"), ("ARTISTS", "A"), ("ARTISTS", "B")]);
        assert_eq!(values(&m, "title"), ["Airbag"]);
        assert_eq!(values(&m, "artist"), ["Radiohead"]);
        assert_eq!(values(&m, "artists"), ["A", "B"]);
    }

    #[test]
    fn musicbrainz_ids_are_translated() {
        let m = load(&[("MUSICBRAINZ_TRACKID", "rec"), ("MUSICBRAINZ_RELEASETRACKID", "trk")]);
        assert_eq!(values(&m, "musicbrainz_recordingid"), ["rec"]);
        assert_eq!(values(&m, "musicbrainz_trackid"), ["trk"]);

        let items = to_items(&m);
        assert!(items.contains(&("MUSICBRAINZ_TRACKID".into(), "rec".into())));
        assert!(items.contains(&("MUSICBRAINZ_RELEASETRACKID".into(), "trk".into())));
    }

    #[test]
    fn totals() {
        let m = load(&[("TRACKTOTAL", "12"), ("DISCTOTAL", "2")]);
        assert_eq!(values(&m, "totaltracks"), ["12"]);
        assert_eq!(values(&m, "totaldiscs"), ["2"]);

        // TOTALTRACKS wins over TRACKTOTAL
        let m = load(&[("TRACKTOTAL", "11"), ("TOTALTRACKS", "12")]);
        assert_eq!(values(&m, "totaltracks"), ["12"]);

        let items = to_items(&m);
        assert!(items.contains(&("TOTALTRACKS".into(), "12".into())));
        assert!(items.contains(&("TRACKTOTAL".into(), "12".into())));
    }

    #[test]
    fn performer_roles() {
        let m = load(&[
            ("PERFORMER", "Joe Barr (Piano)"),
            ("PERFORMER", "Jane (lead (and backing) vocals)"),
            ("PERFORMER", "Nobody"),
        ]);
        assert_eq!(values(&m, "performer:Piano"), ["Joe Barr"]);
        assert_eq!(values(&m, "performer:lead (and backing) vocals"), ["Jane"]);
        assert_eq!(values(&m, "performer"), ["Nobody"]);

        let items = to_items(&m);
        assert!(items.contains(&("PERFORMER".into(), "Joe Barr (Piano)".into())));
        assert!(items.contains(&("PERFORMER".into(), "Jane (lead (and backing) vocals)".into())));
        assert!(items.contains(&("PERFORMER".into(), "Nobody".into())));
    }

    #[test]
    fn lyrics_and_fingerprint() {
        let m = load(&[("UNSYNCEDLYRICS", "la la"), ("FINGERPRINT", "MusicMagic Fingerprintabc")]);
        assert_eq!(values(&m, "lyrics"), ["la la"]);
        assert_eq!(values(&m, "musicip_fingerprint"), ["abc"]);

        let items = to_items(&m);
        assert!(items.contains(&("LYRICS".into(), "la la".into())));
        assert!(items.contains(&("FINGERPRINT".into(), "MusicMagic Fingerprintabc".into())));
    }

    #[test]
    fn preserved_keys_are_not_loaded() {
        let m = load(&[("COVERART", "base64"), ("TITLE", "x")]);
        assert_eq!(m.names().collect::<Vec<_>>(), ["title"]);
    }
}
