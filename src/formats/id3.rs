//! ID3v2 (MP3).
//!
//! The mapping follows MusicBrainz Picard (`picard/formats/id3.py`), with
//! Picard's default settings: ID3v2.4, UTF-8, `TIT1` is grouping and `work`
//! goes to `TXXX:WORK`.
//!
//! Frames that are not part of the mapping (pictures, ratings, private
//! frames, unknown text frames, ...) are not loaded and are kept as they are
//! when saving.
//!
//! Differences from Picard:
//!
//! - `GRP1` (iTunes grouping) is not loaded and is kept as it is, so that
//!   saving doesn't move it to `TIT1`.
//! - `TXXX` frames whose description would be written to a different frame
//!   are loaded as `~id3:TXXX:<description>`, so every frame is saved back
//!   to where it came from.
//! - Values that ID3 can't store (several track numbers, a total without a
//!   number, dates that aren't ISO 8601 timestamps, ...) make the save fail
//!   with a message, instead of being dropped.
//!
//! Limitations of lofty: when reading, it keeps only one frame per URL frame
//! ID, `TXXX` description, or `USLT`/`COMM` language and description, and it
//! parses date frames into timestamps, so dates are normalized. Files with
//! dates it can't parse, or empty ones, can't be read completely (see
//! `Reading`).

use std::borrow::Cow;

use anyhow::{Result, bail};
use lofty::TextEncoding;
use lofty::id3::v2::{
    CommentFrame, ExtendedTextFrame, Frame, FrameId, Id3v2Tag, KeyValueFrame, TextInformationFrame,
    TimestampFrame, UniqueFileIdentifierFrame, UnsynchronizedTextFrame, UrlLinkFrame,
};
use lofty::tag::items::Timestamp;

use crate::metadata::Metadata;

/// Standard frames that map directly to a field.
const TRANSLATE: &[(&str, &str)] = &[
    ("TIT2", "title"),
    ("TIT3", "subtitle"),
    ("TALB", "album"),
    ("TSST", "discsubtitle"),
    ("TSRC", "isrc"),
    ("TPE1", "artist"),
    ("TPE2", "albumartist"),
    ("TPE3", "conductor"),
    ("TPE4", "remixer"),
    ("TEXT", "lyricist"),
    ("TCOM", "composer"),
    ("TENC", "encodedby"),
    ("TBPM", "bpm"),
    ("TKEY", "key"),
    ("TLAN", "language"),
    ("TCON", "genre"),
    ("TMED", "media"),
    ("TMOO", "mood"),
    ("TCOP", "copyright"),
    ("TPUB", "label"),
    ("TDOR", "originaldate"),
    ("TDRC", "date"),
    ("TDRL", "releasedate"),
    ("TSSE", "encodersettings"),
    ("TSOA", "albumsort"),
    ("TSOP", "artistsort"),
    ("TSOT", "titlesort"),
    ("WCOP", "license"),
    ("WOAR", "website"),
    ("COMM", "comment"),
    ("TOAL", "originalalbum"),
    ("TOPE", "originalartist"),
    ("TOFN", "originalfilename"),
    // Informal iTunes extensions
    ("TCMP", "compilation"),
    ("TSOC", "composersort"),
    ("TSO2", "albumartistsort"),
    ("MVNM", "movement"),
];

/// `TXXX` descriptions that map to a field.
const TRANSLATE_FREETEXT: &[(&str, &str)] = &[
    ("MusicBrainz Artist Id", "musicbrainz_artistid"),
    ("MusicBrainz Album Id", "musicbrainz_albumid"),
    ("MusicBrainz Album Artist Id", "musicbrainz_albumartistid"),
    ("MusicBrainz Album Type", "releasetype"),
    ("MusicBrainz Album Status", "releasestatus"),
    ("MusicBrainz TRM Id", "musicbrainz_trmid"),
    ("MusicBrainz Release Track Id", "musicbrainz_trackid"),
    ("MusicBrainz Disc Id", "musicbrainz_discid"),
    ("MusicBrainz Work Id", "musicbrainz_workid"),
    ("MusicBrainz Composer Id", "musicbrainz_composerid"),
    ("MusicBrainz Release Group Id", "musicbrainz_releasegroupid"),
    ("MusicBrainz Original Album Id", "musicbrainz_originalalbumid"),
    ("MusicBrainz Original Artist Id", "musicbrainz_originalartistid"),
    ("MusicBrainz Album Release Country", "releasecountry"),
    ("MusicIP PUID", "musicip_puid"),
    ("Acoustid Fingerprint", "acoustid_fingerprint"),
    ("Acoustid Id", "acoustid_id"),
    ("SCRIPT", "script"),
    ("LICENSE", "license"),
    ("CATALOGNUMBER", "catalognumber"),
    ("BARCODE", "barcode"),
    ("ASIN", "asin"),
    ("MusicMagic Fingerprint", "musicip_fingerprint"),
    ("ARTISTS", "artists"),
    ("ALBUMARTISTS", "albumartists"),
    ("DIRECTOR", "director"),
    ("WORK", "work"),
    ("Writer", "writer"),
    ("SHOWMOVEMENT", "showmovement"),
    ("iTunes_CDDB_1", "itunes_cddb_1"),
    // For backward compatibility of case
    ("writer", "writer"),
];

/// `TXXX` descriptions that are matched case-insensitively.
const TRANSLATE_FREETEXT_CI: &[(&str, &str)] = &[
    ("REPLAYGAIN_ALBUM_GAIN", "replaygain_album_gain"),
    ("REPLAYGAIN_ALBUM_PEAK", "replaygain_album_peak"),
    ("REPLAYGAIN_ALBUM_RANGE", "replaygain_album_range"),
    ("REPLAYGAIN_TRACK_GAIN", "replaygain_track_gain"),
    ("REPLAYGAIN_TRACK_PEAK", "replaygain_track_peak"),
    ("REPLAYGAIN_TRACK_RANGE", "replaygain_track_range"),
    ("REPLAYGAIN_REFERENCE_LOUDNESS", "replaygain_reference_loudness"),
];

/// Obsolete `TXXX` descriptions, loaded but renamed on saving.
const RENAME_FREETEXT: &[(&str, &str)] = &[("Artists", "ARTISTS"), ("Work", "WORK")];

/// Old `TXXX` frames that are loaded as the standard frame they were
/// replaced by, unless that frame is present too.
const UPGRADE_FREETEXT: &[(&str, &str)] = &[
    ("ALBUMARTISTSORT", "TSO2"),
    ("COMPOSERSORT", "TSOC"),
    ("mood", "TMOO"),
    ("RELEASEDATE", "TDRL"),
];

/// Roles in `TIPL` that map to their own field.
const TIPL_ROLES: &[(&str, &str)] = &[
    ("engineer", "engineer"),
    ("arranger", "arranger"),
    ("producer", "producer"),
    ("DJ-mix", "djmixer"),
    ("mix", "mixer"),
];

/// Frames with "number/total" values.
const NUMBER_FRAMES: &[(&str, &str, &str)] = &[
    ("TRCK", "tracknumber", "totaltracks"),
    ("TPOS", "discnumber", "totaldiscs"),
    ("MVIN", "movementnumber", "movementtotal"),
];

/// Frames that are fully described by the metadata and are rewritten on save.
const MANAGED_FRAMES: &[&str] = &["TIT1", "TMCL", "TIPL", "TXXX", "USLT", "TRCK", "TPOS", "MVIN"];

/// Mapped frames that lofty parses into timestamps.
const TIMESTAMP_FRAMES: &[&str] = &["TDOR", "TDRC", "TDRL"];

const UFID_OWNER: &str = "http://musicbrainz.org";
const SEPARATOR: char = '\0';

fn lookup<'a>(table: &[(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn rlookup<'a>(table: &[(&'a str, &'a str)], value: &str) -> Option<&'a str> {
    table.iter().find(|(_, v)| *v == value).map(|(k, _)| *k)
}

fn frame_id(id: &'static str) -> FrameId<'static> {
    FrameId::Valid(Cow::Borrowed(id))
}

fn split(text: &str) -> impl Iterator<Item = &str> {
    text.split(SEPARATOR).filter(|v| !v.is_empty())
}

fn is_valid_lang(lang: &[u8]) -> bool {
    lang.len() == 3 && lang.iter().all(u8::is_ascii_alphabetic)
}

/// The language of a frame, or the default when it's not three letters
/// (some encoders write zero bytes).
fn lang_str(lang: &[u8; 3], default_lang: &str) -> String {
    if is_valid_lang(lang) {
        String::from_utf8_lossy(lang).to_lowercase()
    } else {
        default_lang.to_string()
    }
}

/// Builds `name`, `name:lang`, `name::desc` or `name:lang:desc`, omitting the
/// default language. Same as Picard's `create_lang_desc_tag`.
fn create_lang_desc_tag(name: &str, lang: &str, desc: &str, default_lang: &str) -> String {
    let mut parts = vec![name];
    if !lang.is_empty() && lang != default_lang {
        parts.push(lang);
    } else if !desc.is_empty() {
        parts.push("");
    }
    if !desc.is_empty() {
        parts.push(desc);
    }
    parts.join(":")
}

/// Parses a `name:lang:desc` tag name into `(lang, desc)`. Same as Picard's
/// `parse_lang_desc_tag`.
fn parse_lang_desc_tag<'a>(name: &'a str, default_lang: &'a str) -> (&'a str, &'a str) {
    let lang_and_desc = name.split_once(':').map_or("", |(_, rest)| rest);
    let (lang, desc) = lang_and_desc.split_once(':').unwrap_or((lang_and_desc, ""));
    if lang.chars().count() == 3 {
        (lang, desc)
    } else if !lang.is_empty() {
        (default_lang, lang_and_desc)
    } else {
        (default_lang, desc)
    }
}

/// Language bytes for a frame. lofty refuses to write anything but three
/// ASCII letters, so anything else becomes the default.
fn to_lang(lang: &str, default_lang: &str) -> [u8; 3] {
    let bytes = if is_valid_lang(lang.as_bytes()) {
        lang.as_bytes()
    } else {
        default_lang.as_bytes()
    };
    [bytes[0], bytes[1], bytes[2]]
}

fn add_performer(metadata: &mut Metadata, role: &str, name: &str) {
    if role.is_empty() || role == "performer" {
        metadata.add("performer", name.to_string());
    } else {
        metadata.add(&format!("performer:{role}"), name.to_string());
    }
}

/// Converts ID3v2 frames into metadata.
pub fn from_frames(frames: &[Frame<'_>]) -> Metadata {
    let has_frame = |id: &str| frames.iter().any(|f| f.id_str() == id);

    let mut metadata = Metadata::new();
    for frame in frames {
        match frame {
            Frame::Text(frame) => {
                let id = frame.id().as_str();
                if let Some(&(_, number, total)) = NUMBER_FRAMES.iter().find(|(f, _, _)| *f == id) {
                    load_number(&mut metadata, &frame.value, number, total);
                } else if id == "TIT1" {
                    for value in split(&frame.value) {
                        metadata.add("grouping", value.to_string());
                    }
                } else if let Some(name) = lookup(TRANSLATE, id) {
                    for value in split(&frame.value) {
                        metadata.add(name, value.to_string());
                    }
                }
            }
            Frame::Timestamp(frame) => {
                if let Some(name) = lookup(TRANSLATE, frame.id().as_str()) {
                    metadata.add(name, frame.timestamp.to_string());
                }
            }
            Frame::UserText(frame) => {
                let mut desc: &str = &frame.description;
                if let Some(renamed) = lookup(RENAME_FREETEXT, desc) {
                    desc = renamed;
                }
                let values: Vec<String> = frame.content.split(SEPARATOR).map(String::from).collect();
                let name = if let Some(upgraded) = lookup(UPGRADE_FREETEXT, desc)
                    && !has_frame(upgraded)
                    && (!TIMESTAMP_FRAMES.contains(&upgraded) || parse_timestamp(desc, &values).is_ok())
                {
                    lookup(TRANSLATE, upgraded).unwrap().to_string()
                } else {
                    let name = if let Some(name) = TRANSLATE_FREETEXT_CI
                        .iter()
                        .find(|(d, _)| d.eq_ignore_ascii_case(desc))
                        .map(|(_, n)| n.to_string())
                    {
                        name
                    } else if let Some(name) = lookup(TRANSLATE_FREETEXT, desc) {
                        name.to_string()
                    } else {
                        desc.to_string()
                    };
                    // Use the name only if saving writes it back to this
                    // frame. Otherwise the frame would move or get lost.
                    let target = txxx_description(&name, &values);
                    // Picard matches ReplayGain names case-insensitively,
                    // and reads both "Writer" and "writer".
                    let case_insensitive = TRANSLATE_FREETEXT_CI.iter().any(|(_, n)| *n == name) || name == "writer";
                    let same = |t: String| {
                        if case_insensitive {
                            t.eq_ignore_ascii_case(desc)
                        } else {
                            t == desc
                        }
                    };
                    if target.is_some_and(same) {
                        name
                    } else {
                        format!("~id3:TXXX:{}", frame.description)
                    }
                };
                for value in values {
                    metadata.add(&name, value);
                }
            }
            Frame::Comment(frame) => {
                let name = if frame.description == "iTunes_CDDB_1" {
                    "itunes_cddb_1".to_string()
                } else {
                    create_lang_desc_tag("comment", &lang_str(&frame.language, "eng"), &frame.description, "eng")
                };
                for value in split(&frame.content) {
                    metadata.add(&name, value.to_string());
                }
            }
            Frame::UnsynchronizedText(frame) => {
                let name =
                    create_lang_desc_tag("lyrics", &lang_str(&frame.language, "xxx"), &frame.description, "xxx");
                // ID3 can store only one lyrics value per language and
                // description. Frames that end up with the same name (the
                // language differs only in case, or is invalid) are joined,
                // so the field can still be saved.
                let value = match metadata.get(&name) {
                    Some([existing]) => format!("{existing}\n\n{}", frame.content),
                    _ => frame.content.to_string(),
                };
                metadata.set(&name, vec![value]);
            }
            Frame::Url(frame) => {
                if let Some(name) = lookup(TRANSLATE, frame.id().as_str()) {
                    metadata.add(name, frame.url().to_string());
                }
            }
            Frame::UniqueFileIdentifier(frame) => {
                if frame.owner == UFID_OWNER {
                    let id = String::from_utf8_lossy(&frame.identifier).to_string();
                    metadata.set("musicbrainz_recordingid", vec![id]);
                }
            }
            Frame::KeyValue(frame) => {
                let id = frame.id().as_str();
                for (role, name) in frame.key_value_pairs.iter() {
                    if id == "TIPL"
                        && !name.is_empty()
                        && let Some(field) = lookup(TIPL_ROLES, role)
                    {
                        metadata.add(field, name.to_string());
                    } else {
                        add_performer(&mut metadata, role, name);
                    }
                }
            }
            _ => {}
        }
    }
    metadata
}

/// Parses "3/12" into the number and total fields. Values that don't look
/// like that are kept as they are, so they are not lost on saving.
fn load_number(metadata: &mut Metadata, text: &str, number: &str, total: &str) {
    let text = text.split(SEPARATOR).next().unwrap_or("").trim();
    if text.is_empty() {
        return;
    }
    let (n, t) = text.split_once('/').unwrap_or((text, ""));
    let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if is_number(n) && (t.is_empty() || is_number(t)) {
        metadata.set(number, vec![n.to_string()]);
        if !t.is_empty() {
            metadata.set(total, vec![t.to_string()]);
        }
    } else {
        metadata.set(number, vec![text.to_string()]);
    }
}

/// Whether a frame is rewritten from the metadata on saving.
fn is_managed(frame: &Frame<'_>) -> bool {
    let id = frame.id_str();
    match frame {
        Frame::UniqueFileIdentifier(f) => f.owner == UFID_OWNER,
        Frame::Comment(_) => true,
        _ => MANAGED_FRAMES.contains(&id) || lookup(TRANSLATE, id).is_some(),
    }
}

fn is_valid_url(value: &str) -> bool {
    value
        .split_once("://")
        .is_some_and(|(scheme, rest)| !scheme.is_empty() && !rest.is_empty() && !rest.starts_with('/'))
}

fn is_number_field(name: &str) -> bool {
    NUMBER_FRAMES.iter().any(|(_, n, t)| name == *n || name == *t)
}

/// Whether a field is written to a frame other than `TXXX`.
fn has_own_frame(name: &str, values: &[String]) -> bool {
    let single_url = values.len() == 1 && is_valid_url(&values[0]);
    name == "performer"
        || name.starts_with("performer:")
        || name == "comment"
        || name.starts_with("comment:")
        || name == "lyrics"
        || name.starts_with("lyrics:")
        || rlookup(TIPL_ROLES, name).is_some()
        || name == "musicbrainz_recordingid"
        || name == "grouping"
        || name == "itunes_cddb_1"
        || is_number_field(name)
        || match name {
            "license" | "website" => single_url,
            _ => rlookup(TRANSLATE, name).is_some(),
        }
}

/// The `TXXX` description a field is written to, if it goes to `TXXX`.
fn txxx_description(name: &str, values: &[String]) -> Option<String> {
    if has_own_frame(name, values) {
        return None;
    }
    if let Some(desc) = name.strip_prefix("~id3:TXXX:") {
        return Some(desc.to_string());
    }
    if name.starts_with('~') {
        return None;
    }
    let desc = TRANSLATE_FREETEXT_CI
        .iter()
        .find(|(_, n)| *n == name)
        .map(|(d, _)| *d)
        .or_else(|| rlookup(TRANSLATE_FREETEXT, name).filter(|d| *d != "writer"))
        .unwrap_or(name);
    Some(desc.to_string())
}

/// Parses a date for a timestamp frame. Only values that lofty reads back
/// unchanged are accepted.
fn parse_timestamp(name: &str, values: &[String]) -> Result<Timestamp> {
    let [value] = values else {
        bail!("{name}: ID3 can only store one value");
    };
    match value.parse::<Timestamp>() {
        Ok(ts) if is_valid_timestamp(&ts) && ts.to_string() == *value => Ok(ts),
        _ => bail!("{name}: {value:?} is not a valid ID3 date (use YYYY, YYYY-MM or YYYY-MM-DD)"),
    }
}

/// Whether lofty will write an existing timestamp. Like lofty's own check,
/// this only enforces upper limits, so dates like `2004-00-00` written by
/// other taggers are kept.
fn is_writable_timestamp(ts: &Timestamp) -> bool {
    let at_most = |v: Option<u8>, max: u8| v.is_none_or(|v| v <= max);
    at_most(ts.month, 12) && at_most(ts.day, 31) && at_most(ts.hour, 23) && at_most(ts.minute, 59) && at_most(ts.second, 59)
}

/// Whether a date typed by the user is valid.
fn is_valid_timestamp(ts: &Timestamp) -> bool {
    let in_range = |v: Option<u8>, min: u8, max: u8| v.is_none_or(|v| (min..=max).contains(&v));
    in_range(ts.month, 1, 12)
        && in_range(ts.day, 1, 31)
        && in_range(ts.hour, 0, 23)
        && in_range(ts.minute, 0, 59)
        && in_range(ts.second, 0, 59)
}

fn check_lang(name: &str, lang: &str) -> Result<()> {
    if !is_valid_lang(lang.as_bytes()) {
        bail!("{name}: {lang:?} is not a language code (three letters, e.g. eng)");
    }
    Ok(())
}

/// Latin-1 if the text can be stored in it, as Picard does for some frames,
/// otherwise UTF-8.
fn latin1_if_possible(text: &str) -> TextEncoding {
    if text.chars().all(|c| (c as u32) < 0x100) {
        TextEncoding::Latin1
    } else {
        TextEncoding::UTF8
    }
}

/// Fails if another field was already written to the same COMM/USLT frame
/// (same language and description), since only one of them would be kept.
fn check_frame_key<'a>(
    keys: &mut Vec<(&'a str, [u8; 3], String, String)>,
    id: &'a str,
    lang: [u8; 3],
    desc: &str,
    name: &str,
) -> Result<()> {
    let lang = lang.map(|b| b.to_ascii_lowercase());
    if let Some((.., other)) = keys.iter().find(|(i, l, d, _)| *i == id && *l == lang && d == desc) {
        bail!("{other} and {name} would be saved to the same ID3 frame");
    }
    keys.push((id, lang, desc.to_string(), name.to_string()));
    Ok(())
}

fn single_value<'a>(name: &str, values: &'a [String]) -> Result<&'a String> {
    match values {
        [value] => Ok(value),
        _ => bail!("{name}: ID3 can only store one value"),
    }
}

/// Builds the ID3v2 frames for the metadata. Fields listed in `skip` are
/// not written. Fails if a value can't be stored in ID3.
pub fn to_frames(metadata: &Metadata, skip: &[&str]) -> Result<Vec<Frame<'static>>> {
    let encoding = TextEncoding::UTF8;
    let mut frames: Vec<Frame<'static>> = Vec::new();
    let mut errors = Vec::new();
    let mut tmcl: Vec<(Cow<'static, str>, Cow<'static, str>)> = Vec::new();
    let mut tipl: Vec<(Cow<'static, str>, Cow<'static, str>)> = Vec::new();
    let mut frame_keys: Vec<(&str, [u8; 3], String, String)> = Vec::new();

    let txxx = |desc: String, values: &[String]| -> Frame<'static> {
        ExtendedTextFrame::new(encoding, desc, values.join("\0")).into()
    };

    for &(id, number, total) in NUMBER_FRAMES {
        let n = metadata.get(number).unwrap_or(&[]);
        let t = metadata.get(total).unwrap_or(&[]);
        let value = match (n, t) {
            ([], []) => continue,
            ([n], []) => n.clone(),
            ([n], [t]) => format!("{n}/{t}"),
            ([], _) => {
                errors.push(format!("{total} can't be saved without {number} in ID3"));
                continue;
            }
            _ => {
                errors.push(format!("{number}/{total}: ID3 can only store one value"));
                continue;
            }
        };
        frames.push(TextInformationFrame::new(frame_id(id), latin1_if_possible(&value), value).into());
    }

    for (name, values) in metadata.iter() {
        if values.is_empty() || skip.contains(&name) {
            continue;
        }
        let result: Result<()> = (|| {
            if name == "performer" || name.starts_with("performer:") {
                let role = name.split_once(':').map_or("performer", |(_, role)| role);
                for value in values {
                    tmcl.push((Cow::Owned(role.to_string()), Cow::Owned(value.clone())));
                }
            } else if name == "comment" || name.starts_with("comment:") {
                let (lang, desc) = parse_lang_desc_tag(name, "eng");
                check_lang(name, lang)?;
                // Picard writes iTunes comments (iTunNORM, ...) as Latin-1.
                let encoding = if desc.to_lowercase().starts_with("itun") {
                    latin1_if_possible(&values.join(""))
                } else {
                    encoding
                };
                let lang = to_lang(lang, "eng");
                check_frame_key(&mut frame_keys, "COMM", lang, desc, name)?;
                frames.push(CommentFrame::new(encoding, lang, desc.to_string(), values.join("\0")).into());
            } else if name == "lyrics" || name.starts_with("lyrics:") {
                let (lang, desc) = parse_lang_desc_tag(name, "xxx");
                check_lang(name, lang)?;
                let value = single_value(name, values)?;
                let lang = to_lang(lang, "xxx");
                check_frame_key(&mut frame_keys, "USLT", lang, desc, name)?;
                let frame = UnsynchronizedTextFrame::new(encoding, lang, desc.to_string(), value.clone());
                frames.push(frame.into());
            } else if let Some(role) = rlookup(TIPL_ROLES, name) {
                for value in values {
                    tipl.push((Cow::Borrowed(role), Cow::Owned(value.clone())));
                }
            } else if name == "musicbrainz_recordingid" {
                let value = single_value(name, values)?;
                frames.push(UniqueFileIdentifierFrame::new(UFID_OWNER, value.clone().into_bytes()).into());
            } else if name == "grouping" {
                frames.push(TextInformationFrame::new(frame_id("TIT1"), encoding, values.join("\0")).into());
            } else if name == "itunes_cddb_1" {
                let value = values.join("\0");
                let frame = CommentFrame::new(latin1_if_possible(&value), *b"eng", "iTunes_CDDB_1", value);
                frames.push(frame.into());
            } else if is_number_field(name) {
                // Written above.
            } else if let Some(desc) = txxx_description(name, values) {
                frames.push(txxx(desc, values));
            } else if let Some(id) = rlookup(TRANSLATE, name) {
                if id.starts_with('W') {
                    frames.push(UrlLinkFrame::new(frame_id(id), values[0].clone()).into());
                } else if TIMESTAMP_FRAMES.contains(&id) {
                    let ts = parse_timestamp(name, values)?;
                    frames.push(TimestampFrame::new(frame_id(id), encoding, ts).into());
                } else {
                    frames.push(TextInformationFrame::new(frame_id(id), encoding, values.join("\0")).into());
                }
            }
            // Other names starting with "~" are internal and not saved.
            Ok(())
        })();
        if let Err(err) = result {
            errors.push(err.to_string());
        }
    }

    if !tmcl.is_empty() {
        frames.push(KeyValueFrame::new(frame_id("TMCL"), encoding, tmcl).into());
    }
    if !tipl.is_empty() {
        frames.push(KeyValueFrame::new(frame_id("TIPL"), encoding, tipl).into());
    }
    if !errors.is_empty() {
        bail!("{}", errors.join("; "));
    }
    Ok(frames)
}

/// Replaces the managed frames of the tag with frames built from the metadata.
///
/// Date frames whose field is unchanged since loading are kept as they are,
/// because lofty normalizes dates on reading.
pub fn update_tag(tag: &mut Id3v2Tag, original: &Metadata, metadata: &Metadata) -> Result<()> {
    // A date is kept only if it came from a valid timestamp frame of its
    // own (not from an upgraded TXXX), so the kept frame can be written.
    let has_valid_frame = |id: &str| {
        tag.iter()
            .any(|f| matches!(f, Frame::Timestamp(f) if f.id().as_str() == id && is_writable_timestamp(&f.timestamp)))
    };
    let kept_ids: Vec<&str> = TIMESTAMP_FRAMES
        .iter()
        .copied()
        .filter(|id| {
            let name = lookup(TRANSLATE, id).unwrap();
            metadata.get(name).is_some() && original.get(name) == metadata.get(name) && has_valid_frame(id)
        })
        .collect();
    let unchanged_dates: Vec<&str> = kept_ids.iter().filter_map(|id| lookup(TRANSLATE, id)).collect();

    let frames = to_frames(metadata, &unchanged_dates)?;
    tag.retain(|frame| !is_managed(frame) || kept_ids.contains(&frame.id_str()));
    for frame in frames {
        tag.insert(frame);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values<'a>(m: &'a Metadata, name: &str) -> Vec<&'a str> {
        m.get(name)
            .map(|v| v.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    fn text(id: &'static str, value: &str) -> Frame<'static> {
        TextInformationFrame::new(frame_id(id), TextEncoding::UTF8, value.to_string()).into()
    }

    fn txxx(desc: &str, value: &str) -> Frame<'static> {
        ExtendedTextFrame::new(TextEncoding::UTF8, desc.to_string(), value.to_string()).into()
    }

    fn round_trip(metadata: &Metadata) -> Metadata {
        from_frames(&to_frames(metadata, &[]).unwrap())
    }

    #[test]
    fn text_frames() {
        let m = from_frames(&[text("TIT2", "Airbag"), text("TPE1", "A\0B"), text("TCON", "Rock")]);
        assert_eq!(values(&m, "title"), ["Airbag"]);
        assert_eq!(values(&m, "artist"), ["A", "B"]);
        assert_eq!(values(&m, "genre"), ["Rock"]);
        assert_eq!(round_trip(&m), m);
    }

    #[test]
    fn track_and_disc_numbers() {
        let m = from_frames(&[text("TRCK", "3/12"), text("TPOS", "1")]);
        assert_eq!(values(&m, "tracknumber"), ["3"]);
        assert_eq!(values(&m, "totaltracks"), ["12"]);
        assert_eq!(values(&m, "discnumber"), ["1"]);
        assert_eq!(values(&m, "totaldiscs"), Vec::<&str>::new());
        assert_eq!(round_trip(&m), m);

        // Invalid values are kept as they are.
        let m = from_frames(&[text("TRCK", "A1")]);
        assert_eq!(values(&m, "tracknumber"), ["A1"]);
    }

    #[test]
    fn user_text_frames() {
        let m = from_frames(&[
            txxx("MusicBrainz Album Id", "album-id"),
            txxx("Artists", "A\0B"),
            txxx("replaygain_track_gain", "-1 dB"),
            txxx("My Custom", "x"),
            txxx("title", "conflict"),
        ]);
        assert_eq!(values(&m, "musicbrainz_albumid"), ["album-id"]);
        assert_eq!(values(&m, "artists"), ["A", "B"]);
        assert_eq!(values(&m, "replaygain_track_gain"), ["-1 dB"]);
        assert_eq!(values(&m, "My Custom"), ["x"]);
        assert_eq!(values(&m, "~id3:TXXX:title"), ["conflict"]);
        assert_eq!(round_trip(&m), m);

        let frames = to_frames(&m, &[]).unwrap();
        let descs: Vec<&str> = frames
            .iter()
            .filter_map(|f| match f {
                Frame::UserText(f) => Some(&*f.description),
                _ => None,
            })
            .collect();
        assert!(descs.contains(&"ARTISTS"));
        assert!(descs.contains(&"REPLAYGAIN_TRACK_GAIN"));
        assert!(descs.contains(&"title"));
    }

    #[test]
    fn upgraded_user_text_frames() {
        let m = from_frames(&[txxx("ALBUMARTISTSORT", "Beatles, The")]);
        assert_eq!(values(&m, "albumartistsort"), ["Beatles, The"]);
        let frames = to_frames(&m, &[]).unwrap();
        assert!(frames.iter().any(|f| f.id_str() == "TSO2"));

        // Not upgraded when the new frame exists.
        let m = from_frames(&[text("TSO2", "New"), txxx("ALBUMARTISTSORT", "Old")]);
        assert_eq!(values(&m, "albumartistsort"), ["New"]);
        assert_eq!(values(&m, "ALBUMARTISTSORT"), ["Old"]);
    }

    #[test]
    fn recording_id() {
        let frames: Vec<Frame> = vec![
            UniqueFileIdentifierFrame::new(UFID_OWNER, b"rec-id".to_vec()).into(),
            UniqueFileIdentifierFrame::new("http://example.com", b"other".to_vec()).into(),
        ];
        let m = from_frames(&frames);
        assert_eq!(values(&m, "musicbrainz_recordingid"), ["rec-id"]);
        assert_eq!(round_trip(&m), m);
    }

    #[test]
    fn comments_and_lyrics() {
        let frames: Vec<Frame> = vec![
            CommentFrame::new(TextEncoding::UTF8, *b"eng", "", "plain").into(),
            CommentFrame::new(TextEncoding::UTF8, *b"eng", "notes", "with desc").into(),
            CommentFrame::new(TextEncoding::UTF8, *b"deu", "", "german").into(),
            UnsynchronizedTextFrame::new(TextEncoding::UTF8, *b"XXX", "", "la\nla").into(),
            UnsynchronizedTextFrame::new(TextEncoding::UTF8, *b"eng", "", "english").into(),
        ];
        let m = from_frames(&frames);
        assert_eq!(values(&m, "comment"), ["plain"]);
        assert_eq!(values(&m, "comment::notes"), ["with desc"]);
        assert_eq!(values(&m, "comment:deu"), ["german"]);
        assert_eq!(values(&m, "lyrics"), ["la\nla"]);
        assert_eq!(values(&m, "lyrics:eng"), ["english"]);
        assert_eq!(round_trip(&m), m);
    }

    #[test]
    fn people() {
        let tmcl: Vec<(Cow<str>, Cow<str>)> = vec![
            ("piano".into(), "Joe".into()),
            ("performer".into(), "Jane".into()),
        ];
        let tipl: Vec<(Cow<str>, Cow<str>)> = vec![
            ("producer".into(), "Nigel".into()),
            ("DJ-mix".into(), "DJ".into()),
            ("vocals".into(), "Thom".into()),
        ];
        let frames: Vec<Frame> = vec![
            KeyValueFrame::new(frame_id("TMCL"), TextEncoding::UTF8, tmcl).into(),
            KeyValueFrame::new(frame_id("TIPL"), TextEncoding::UTF8, tipl).into(),
        ];
        let m = from_frames(&frames);
        assert_eq!(values(&m, "performer:piano"), ["Joe"]);
        assert_eq!(values(&m, "performer"), ["Jane"]);
        assert_eq!(values(&m, "producer"), ["Nigel"]);
        assert_eq!(values(&m, "djmixer"), ["DJ"]);
        // Performer roles in TIPL (as written by ID3v2.3 IPLS) are performers.
        assert_eq!(values(&m, "performer:vocals"), ["Thom"]);
        assert_eq!(round_trip(&m), m);
    }

    #[test]
    fn urls() {
        let mut m = Metadata::new();
        m.set("website", vec!["https://example.com/".into()]);
        m.set("license", vec!["not a url".into()]);
        let frames = to_frames(&m, &[]).unwrap();
        assert!(frames.iter().any(|f| f.id_str() == "WOAR"));
        assert!(frames.iter().any(|f| matches!(f, Frame::UserText(t) if t.description == "LICENSE")));
        assert_eq!(round_trip(&m), m);
    }

    #[test]
    fn lang_desc_tags() {
        assert_eq!(parse_lang_desc_tag("comment", "eng"), ("eng", ""));
        assert_eq!(parse_lang_desc_tag("comment:deu", "eng"), ("deu", ""));
        assert_eq!(parse_lang_desc_tag("comment:deu:x:y", "eng"), ("deu", "x:y"));
        assert_eq!(parse_lang_desc_tag("comment::desc", "eng"), ("eng", "desc"));
        assert_eq!(parse_lang_desc_tag("comment:desc", "eng"), ("eng", "desc"));
        assert_eq!(create_lang_desc_tag("comment", "eng", "", "eng"), "comment");
        assert_eq!(create_lang_desc_tag("comment", "eng", "d", "eng"), "comment::d");
        assert_eq!(create_lang_desc_tag("comment", "deu", "d", "eng"), "comment:deu:d");
    }

    fn set(m: &mut Metadata, name: &str, values: &[&str]) {
        m.set(name, values.iter().map(|v| v.to_string()).collect());
    }

    fn save_error(m: &Metadata) -> String {
        to_frames(m, &[]).unwrap_err().to_string()
    }

    #[test]
    fn dates() {
        let mut m = Metadata::new();
        for date in ["1997", "1997-05", "1997-05-21", "1997-05-21T10:20:30"] {
            set(&mut m, "date", &[date]);
            assert_eq!(round_trip(&m), m, "{date}");
        }
        for date in ["1997/05/21", "May 1997", "97", "1997-13-01", "1997-5-1"] {
            set(&mut m, "date", &[date]);
            assert!(save_error(&m).contains("not a valid ID3 date"), "{date}");
        }
        set(&mut m, "date", &["1997", "2000"]);
        assert!(save_error(&m).contains("one value"));
    }

    #[test]
    fn unchanged_dates_are_kept_as_they_are() {
        let ts: Timestamp = "1997-05-21".parse().unwrap();
        let mut tag = Id3v2Tag::new();
        tag.insert(TimestampFrame::new(frame_id("TDRC"), TextEncoding::UTF8, ts).into());
        let original = from_frames(&tag);
        let mut metadata = original.clone();
        set(&mut metadata, "title", &["New"]);
        // Would be rejected if it were written.
        metadata.set("date", original.get("date").unwrap().to_vec());
        update_tag(&mut tag, &original, &metadata).unwrap();
        assert!(tag.iter().any(|f| f.id_str() == "TDRC"));
        assert!(tag.iter().any(|f| f.id_str() == "TIT2"));
    }

    #[test]
    fn number_fields_that_id3_cannot_store() {
        let mut m = Metadata::new();
        set(&mut m, "totaltracks", &["12"]);
        assert!(save_error(&m).contains("without tracknumber"));
        set(&mut m, "tracknumber", &["3", "4"]);
        assert!(save_error(&m).contains("one value"));
    }

    #[test]
    fn invalid_languages() {
        let frames: Vec<Frame> = vec![
            UnsynchronizedTextFrame::new(TextEncoding::UTF8, [0, 0, 0], "", "words").into(),
            CommentFrame::new(TextEncoding::UTF8, *b"12x", "", "text").into(),
        ];
        let m = from_frames(&frames);
        assert_eq!(values(&m, "lyrics"), ["words"]);
        assert_eq!(values(&m, "comment"), ["text"]);

        let mut m = Metadata::new();
        set(&mut m, "comment:12x", &["text"]);
        assert!(save_error(&m).contains("not a language code"));
    }

    #[test]
    fn website() {
        let mut m = Metadata::new();
        set(&mut m, "website", &["https://a.com/"]);
        assert_eq!(round_trip(&m), m);
        set(&mut m, "website", &["https://a.com/", "https://b.com/"]);
        assert_eq!(round_trip(&m), m);
        set(&mut m, "website", &["not a url"]);
        assert_eq!(round_trip(&m), m);
    }

    #[test]
    fn user_text_frames_stay_where_they_were() {
        for desc in ["~foo", "tracknumber", "performer", "producer", "musicbrainz_recordingid", "lyrics", "date"] {
            let m = from_frames(&[txxx(desc, "x")]);
            assert_eq!(values(&m, &format!("~id3:TXXX:{desc}")), ["x"], "{desc}");
            let frames = to_frames(&m, &[]).unwrap();
            assert!(
                matches!(&frames[..], [Frame::UserText(f)] if f.description == desc),
                "{desc}: {frames:?}"
            );
        }
        // A single URL in TXXX:website would be written to WOAR.
        let m = from_frames(&[txxx("website", "https://a.com/")]);
        assert_eq!(values(&m, "~id3:TXXX:website"), ["https://a.com/"]);
    }

    #[test]
    fn itunes_grouping_is_not_loaded() {
        let m = from_frames(&[text("GRP1", "g")]);
        assert!(m.get("grouping").is_none());
        let mut tag = Id3v2Tag::new();
        tag.insert(text("GRP1", "g"));
        update_tag(&mut tag, &Metadata::new(), &Metadata::new()).unwrap();
        assert!(tag.iter().any(|f| f.id_str() == "GRP1"));
    }

    #[test]
    fn unchanged_release_date_from_user_text_is_kept() {
        let mut tag = Id3v2Tag::new();
        tag.insert(txxx("RELEASEDATE", "2000-01-02"));
        let original = from_frames(&tag);
        assert_eq!(values(&original, "releasedate"), ["2000-01-02"]);
        let mut metadata = original.clone();
        set(&mut metadata, "title", &["New"]);
        update_tag(&mut tag, &original, &metadata).unwrap();
        assert_eq!(values(&from_frames(&tag), "releasedate"), ["2000-01-02"]);

        // Not a valid date: stays a plain TXXX field.
        let m = from_frames(&[txxx("RELEASEDATE", "Jan 2000")]);
        assert_eq!(values(&m, "RELEASEDATE"), ["Jan 2000"]);
        assert_eq!(round_trip(&m), m);
    }

    #[test]
    fn duplicate_lyrics_are_joined() {
        let frames: Vec<Frame> = vec![
            UnsynchronizedTextFrame::new(TextEncoding::UTF8, *b"xxx", "", "a").into(),
            UnsynchronizedTextFrame::new(TextEncoding::UTF8, *b"XXX", "", "b").into(),
        ];
        let m = from_frames(&frames);
        assert_eq!(values(&m, "lyrics"), ["a\n\nb"]);
        assert!(to_frames(&m, &[]).is_ok());
    }

    #[test]
    fn fields_saved_to_the_same_frame() {
        let mut m = Metadata::new();
        set(&mut m, "comment", &["a"]);
        set(&mut m, "comment:eng", &["b"]);
        assert!(save_error(&m).contains("same ID3 frame"));
    }

    #[test]
    fn user_text_case_is_kept() {
        let m = from_frames(&[txxx("barcode", "123")]);
        assert_eq!(values(&m, "~id3:TXXX:barcode"), ["123"]);
        let frames = to_frames(&m, &[]).unwrap();
        assert!(matches!(&frames[..], [Frame::UserText(f)] if f.description == "barcode"));
    }

    #[test]
    fn non_latin1_numbers() {
        let mut m = Metadata::new();
        set(&mut m, "tracknumber", &["Ⅲ"]);
        assert_eq!(round_trip(&m), m);
    }

    #[test]
    fn unchanged_zero_dates_are_kept() {
        let ts: Timestamp = "2004-00-00".parse().unwrap();
        let mut tag = Id3v2Tag::new();
        tag.insert(TimestampFrame::new(frame_id("TDRC"), TextEncoding::UTF8, ts).into());
        let original = from_frames(&tag);
        let mut metadata = original.clone();
        set(&mut metadata, "title", &["New"]);
        update_tag(&mut tag, &original, &metadata).unwrap();
        assert!(tag.iter().any(|f| f.id_str() == "TDRC"));
    }

    #[test]
    fn lowercase_writer() {
        let m = from_frames(&[txxx("writer", "w")]);
        assert_eq!(values(&m, "writer"), ["w"]);
    }
}
