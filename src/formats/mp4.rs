//! MP4 / iTunes metadata (M4A).
//!
//! The mapping follows MusicBrainz Picard (`picard/formats/mp4.py`).
//!
//! Atoms that are not part of the mapping (cover art, freeform atoms outside
//! `com.apple.iTunes`, atoms with non-text data, ...) are not loaded and are
//! kept as they are when saving.
//!
//! Differences from Picard:
//!
//! - Atoms whose fields weren't changed are kept as lofty read them, so
//!   their data type stays the same (see the lofty limitations below).
//! - Custom freeform atoms keep the case of their name when saved.
//! - Freeform atoms that would be saved under a different name are loaded
//!   as `~mp4:<name>`, so they are saved back where they came from: names
//!   that would go to another atom (`TITLE` would go to `©nam`), case
//!   variants of Picard's names (`mood` instead of `MOOD`), a second atom
//!   differing only in case, and names that aren't valid field names.
//! - Values MP4 can't store (a track number that isn't a number, a total
//!   without a number, performer roles, ...) make the save fail with a
//!   message, instead of being dropped.
//!
//! lofty limitations: atoms it can't parse make loading fail (strict
//! parsing), but empty data atoms are dropped when reading. Every atom is
//! re-encoded on saving, so even kept atoms can change bytes: trailing NULs
//! in UTF-8 text are dropped, signed integers (`stik`, `rtng`, `tmpo`, ...)
//! are written as 4 bytes, booleans (`cpil`, `pgap`, `hdvd`, ...) as one
//! byte, and the locale is reset. Repeated atoms with UTF-16 text can't be
//! saved (see `fix_utf16`).

use std::borrow::Cow;

use anyhow::{Result, bail};
use lofty::mp4::{Atom, AtomData, AtomIdent, DataType, Ilst};

use crate::metadata::{Metadata, is_valid_field_name};

/// Text atoms.
const TEXT_ATOMS: &[(&[u8; 4], &str)] = &[
    (b"\xa9ART", "artist"),
    (b"\xa9nam", "title"),
    (b"\xa9alb", "album"),
    (b"\xa9wrt", "composer"),
    (b"aART", "albumartist"),
    (b"\xa9grp", "grouping"),
    (b"\xa9day", "date"),
    (b"\xa9gen", "genre"),
    (b"\xa9lyr", "lyrics"),
    (b"\xa9cmt", "comment"),
    (b"\xa9too", "encodedby"),
    (b"\xa9dir", "director"),
    (b"cprt", "copyright"),
    (b"soal", "albumsort"),
    (b"soaa", "albumartistsort"),
    (b"soar", "artistsort"),
    (b"sonm", "titlesort"),
    (b"soco", "composersort"),
    (b"sosn", "showsort"),
    (b"tvsh", "show"),
    (b"purl", "podcasturl"),
    (b"catg", "podcastcategory"),
    (b"ldes", "podcastdesc"),
    (b"egid", "podcastid"),
    (b"keyw", "podcastkeywords"),
    (b"\xa9mvn", "movement"),
    (b"\xa9wrk", "work"),
];

/// Boolean atoms, stored as "1" and "0". lofty reads `shwm` as a boolean too.
const BOOL_ATOMS: &[(&[u8; 4], &str)] = &[
    (b"pcst", "podcast"),
    (b"cpil", "compilation"),
    (b"pgap", "gapless"),
    (b"shwm", "showmovement"),
];

/// Integer atoms (16-bit).
const INT_ATOMS: &[(&[u8; 4], &str)] = &[
    (b"tmpo", "bpm"),
    (b"\xa9mvi", "movementnumber"),
    (b"\xa9mvc", "movementtotal"),
];

/// Number pairs: atom, number field, total field.
const PAIR_ATOMS: &[(&[u8; 4], &str, &str)] = &[
    (b"trkn", "tracknumber", "totaltracks"),
    (b"disk", "discnumber", "totaldiscs"),
];

const ITUNES: &str = "com.apple.iTunes";

/// Freeform `----:com.apple.iTunes:<name>` atoms.
const FREEFORM: &[(&str, &str)] = &[
    ("MusicBrainz Track Id", "musicbrainz_recordingid"),
    ("MusicBrainz Artist Id", "musicbrainz_artistid"),
    ("MusicBrainz Album Id", "musicbrainz_albumid"),
    ("MusicBrainz Album Artist Id", "musicbrainz_albumartistid"),
    ("MusicIP PUID", "musicip_puid"),
    ("MusicBrainz Album Status", "releasestatus"),
    ("MusicBrainz Album Release Country", "releasecountry"),
    ("MusicBrainz Album Type", "releasetype"),
    ("MusicBrainz Disc Id", "musicbrainz_discid"),
    ("MusicBrainz TRM Id", "musicbrainz_trmid"),
    ("MusicBrainz Work Id", "musicbrainz_workid"),
    ("MusicBrainz Composer Id", "musicbrainz_composerid"),
    ("MusicBrainz Release Group Id", "musicbrainz_releasegroupid"),
    ("MusicBrainz Release Track Id", "musicbrainz_trackid"),
    ("MusicBrainz Original Album Id", "musicbrainz_originalalbumid"),
    ("MusicBrainz Original Artist Id", "musicbrainz_originalartistid"),
    ("Acoustid Fingerprint", "acoustid_fingerprint"),
    ("Acoustid Id", "acoustid_id"),
    ("ASIN", "asin"),
    ("BARCODE", "barcode"),
    ("PRODUCER", "producer"),
    ("LYRICIST", "lyricist"),
    ("CONDUCTOR", "conductor"),
    ("ENGINEER", "engineer"),
    ("MIXER", "mixer"),
    ("DJMIXER", "djmixer"),
    ("REMIXER", "remixer"),
    ("ISRC", "isrc"),
    ("MEDIA", "media"),
    ("LABEL", "label"),
    ("LICENSE", "license"),
    ("CATALOGNUMBER", "catalognumber"),
    ("SUBTITLE", "subtitle"),
    ("DISCSUBTITLE", "discsubtitle"),
    ("MOOD", "mood"),
    ("SCRIPT", "script"),
    ("LANGUAGE", "language"),
    ("ARTISTS", "artists"),
    ("ALBUMARTISTS", "albumartists"),
    ("WORK", "work"),
    ("initialkey", "key"),
    ("iTunes_CDDB_1", "itunes_cddb_1"),
];

/// Freeform atoms matched case-insensitively. The case found in the file
/// is kept when saving.
const FREEFORM_CI: &[(&str, &str)] = &[
    ("REPLAYGAIN_ALBUM_GAIN", "replaygain_album_gain"),
    ("REPLAYGAIN_ALBUM_PEAK", "replaygain_album_peak"),
    ("REPLAYGAIN_ALBUM_RANGE", "replaygain_album_range"),
    ("REPLAYGAIN_TRACK_GAIN", "replaygain_track_gain"),
    ("REPLAYGAIN_TRACK_PEAK", "replaygain_track_peak"),
    ("REPLAYGAIN_TRACK_RANGE", "replaygain_track_range"),
    ("REPLAYGAIN_REFERENCE_LOUDNESS", "replaygain_reference_loudness"),
    ("RELEASEDATE", "releasedate"),
];

const MUSICMAGIC_PREFIX: &str = "MusicMagic Fingerprint";

/// Prefix for freeform iTunes atoms that keep their exact name.
const RAW_PREFIX: &str = "~mp4:";

fn fourcc_lookup<'a>(table: &[(&[u8; 4], &'a str)], fourcc: &[u8; 4]) -> Option<&'a str> {
    table.iter().find(|(f, _)| *f == fourcc).map(|(_, n)| *n)
}

fn fourcc_rlookup(table: &[(&'static [u8; 4], &str)], name: &str) -> Option<&'static [u8; 4]> {
    table.iter().find(|(_, n)| *n == name).map(|(f, _)| *f)
}

fn freeform_ident(name: &str) -> AtomIdent<'static> {
    AtomIdent::Freeform {
        mean: Cow::Borrowed(ITUNES),
        name: Cow::Owned(name.to_string()),
    }
}

/// The values of an atom as text, or `None` if any of its data isn't text.
fn text_values(atom: &Atom<'_>) -> Option<Vec<String>> {
    atom.data()
        .map(|data| match data {
            AtomData::UTF8(s) | AtomData::UTF16(s) => Some(s.clone()),
            // Freeform atoms written without a type, unless they look binary.
            AtomData::Unknown {
                code: DataType::Reserved,
                data,
            } => String::from_utf8(data.clone())
                .ok()
                .filter(|s| !s.trim_end_matches('\0').chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))),
            _ => None,
        })
        .collect()
}

fn int_values(atom: &Atom<'_>) -> Option<Vec<String>> {
    atom.data()
        .map(|data| match data {
            AtomData::SignedInteger(i) => Some(i.to_string()),
            AtomData::UnsignedInteger(i) => Some(i.to_string()),
            // Written by us as 16-bit integers, before being read back.
            AtomData::Unknown {
                code: DataType::BeSignedInteger,
                data,
            } if data.len() == 2 => Some(i16::from_be_bytes([data[0], data[1]]).to_string()),
            _ => None,
        })
        .collect()
}

fn bool_value(atom: &Atom<'_>) -> Option<String> {
    match atom.data().next()? {
        AtomData::Bool(b) => Some(if *b { "1" } else { "0" }.to_string()),
        AtomData::SignedInteger(i) => Some(if *i != 0 { "1" } else { "0" }.to_string()),
        AtomData::UnsignedInteger(i) => Some(if *i != 0 { "1" } else { "0" }.to_string()),
        _ => None,
    }
}

/// `(number, total)` from a `trkn`/`disk` atom.
fn pair_value(atom: &Atom<'_>) -> Option<(u16, u16)> {
    match atom.data().next()? {
        AtomData::Unknown { data, .. } if data.len() >= 6 => Some((
            u16::from_be_bytes([data[2], data[3]]),
            u16::from_be_bytes([data[4], data[5]]),
        )),
        _ => None,
    }
}

/// The field name for a freeform iTunes atom, before the symmetry check.
fn freeform_field(name: &str) -> String {
    if let Some((_, field)) = FREEFORM.iter().find(|(n, _)| *n == name) {
        return field.to_string();
    }
    if let Some((_, field)) = FREEFORM_CI.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        return field.to_string();
    }
    // Picard reads other freeform atoms case-insensitively.
    name.to_lowercase()
}

/// Whether the atom for a field may differ in case from the field's
/// default atom name: ReplayGain and custom names, not Picard's own table.
fn is_case_insensitive(field: &str) -> bool {
    FREEFORM_CI.iter().any(|(_, f)| *f == field) || !FREEFORM.iter().any(|(_, f)| *f == field)
}

/// Fields with their values, as loaded from one atom.
type Fields = Vec<(String, Vec<String>)>;

/// The fields an atom loads as. `None` if the atom isn't part of the mapping.
/// `taken` holds the freeform fields already loaded from other atoms, so an
/// atom differing only in case from an earlier one gets its own field.
fn load_atom(atom: &Atom<'_>, taken: &mut Vec<String>) -> Option<Fields> {
    let field = |name: &str, values: Vec<String>| Some(vec![(name.to_string(), values)]);
    match atom.ident() {
        AtomIdent::Fourcc(fourcc) => {
            if let Some(name) = fourcc_lookup(TEXT_ATOMS, fourcc) {
                field(name, text_values(atom)?)
            } else if let Some(name) = fourcc_lookup(BOOL_ATOMS, fourcc) {
                field(name, vec![bool_value(atom)?])
            } else if let Some(name) = fourcc_lookup(INT_ATOMS, fourcc) {
                field(name, int_values(atom)?)
            } else if let Some(&(_, number, total)) = PAIR_ATOMS.iter().find(|(f, _, _)| *f == fourcc) {
                // Like Picard: the number is always loaded, the total if set.
                let (n, t) = pair_value(atom)?;
                let mut fields = vec![(number.to_string(), vec![n.to_string()])];
                if t > 0 {
                    fields.push((total.to_string(), vec![t.to_string()]));
                }
                Some(fields)
            } else {
                None
            }
        }
        AtomIdent::Freeform { mean, name } if mean == ITUNES => {
            let values: Vec<String> = text_values(atom)?
                .into_iter()
                .map(|v| v.trim_end_matches('\0').to_string())
                .collect();
            if name == "fingerprint" && values.iter().all(|v| v.starts_with(MUSICMAGIC_PREFIX)) {
                let values = values.iter().map(|v| v[MUSICMAGIC_PREFIX.len()..].to_string()).collect();
                return field("musicip_fingerprint", values);
            }
            let candidate = freeform_field(name);
            // Use the field name only if saving writes it back to this atom,
            // and no other atom was loaded as it.
            let same = freeform_name(&candidate).is_some_and(|target| {
                if is_case_insensitive(&candidate) {
                    target.eq_ignore_ascii_case(name)
                } else {
                    target == *name
                }
            });
            let name = if same && is_valid_field_name(&candidate) && !taken.contains(&candidate) {
                candidate
            } else {
                format!("{RAW_PREFIX}{name}")
            };
            taken.push(name.clone());
            field(&name, values)
        }
        _ => None,
    }
}

/// Every atom with the fields it loads as, in the order of the `ilst`.
fn load_atoms(ilst: &Ilst) -> Vec<(&Atom<'static>, Option<Fields>)> {
    let mut taken = Vec::new();
    ilst.into_iter().map(|atom| (atom, load_atom(atom, &mut taken))).collect()
}

/// Converts the atoms into metadata.
pub fn from_ilst(ilst: &Ilst) -> Metadata {
    let mut metadata = Metadata::new();
    for (_, fields) in load_atoms(ilst) {
        for (name, values) in fields.into_iter().flatten() {
            for value in values {
                metadata.add(&name, value);
            }
        }
    }
    metadata
}

/// Whether a field has an atom of its own (not a freeform iTunes atom).
fn has_own_atom(name: &str) -> bool {
    fourcc_rlookup(TEXT_ATOMS, name).is_some()
        || fourcc_rlookup(BOOL_ATOMS, name).is_some()
        || fourcc_rlookup(INT_ATOMS, name).is_some()
        || PAIR_ATOMS.iter().any(|(_, n, t)| name == *n || name == *t)
        || name.starts_with("lyrics:")
        || name == "musicip_fingerprint"
}

/// The freeform iTunes atom name a field is written to, if any. For fields
/// matched case-insensitively this is the default case.
fn freeform_name(name: &str) -> Option<String> {
    if has_own_atom(name) {
        return None;
    }
    if let Some(raw) = name.strip_prefix(RAW_PREFIX) {
        return Some(raw.to_string());
    }
    if name.starts_with('~') || name.contains(':') {
        return None;
    }
    let atom_name = FREEFORM
        .iter()
        .chain(FREEFORM_CI)
        .find(|(_, f)| *f == name)
        .map_or(name, |(n, _)| *n);
    Some(atom_name.to_string())
}

fn text_atom(ident: AtomIdent<'static>, values: &[String]) -> Option<Atom<'static>> {
    Atom::from_collection(ident, values.iter().map(|v| AtomData::UTF8(v.clone())).collect())
}

/// Parses a number, requiring it to be written the way it will be read
/// back (no spaces or leading zeros).
fn parse_number<T: std::str::FromStr + ToString>(name: &str, value: &str) -> Result<T> {
    match value.parse::<T>() {
        Ok(n) if n.to_string() == value => Ok(n),
        _ => bail!("{name}: {value:?} is not a number"),
    }
}

fn pair_atom(fourcc: &[u8; 4], number: &str, total: &str, metadata: &Metadata) -> Result<Option<Atom<'static>>> {
    let n = metadata.get(number).unwrap_or(&[]);
    let t = metadata.get(total).unwrap_or(&[]);
    let (n, t): (u16, u16) = match (n, t) {
        ([], []) => return Ok(None),
        ([n], []) => (parse_number::<u16>(number, n)?, 0),
        ([n], [t]) => (parse_number(number, n)?, parse_number(total, t)?),
        ([], [_]) => bail!("{total}: MP4 can't store it without {number}"),
        _ => bail!("{number}/{total}: MP4 can only store one value"),
    };
    if t == 0 && !metadata.get(total).unwrap_or(&[]).is_empty() {
        bail!("{total}: MP4 can't store 0");
    }
    let [n0, n1] = n.to_be_bytes();
    let [t0, t1] = t.to_be_bytes();
    let mut data = vec![0, 0, n0, n1, t0, t1];
    if fourcc == b"trkn" {
        data.extend_from_slice(&[0, 0]);
    }
    let value = AtomData::Unknown {
        code: DataType::Reserved,
        data,
    };
    Ok(Some(Atom::new(AtomIdent::Fourcc(*fourcc), value)))
}

/// Builds the atom for one field. `freeform_names` maps fields to the
/// freeform atom names they were loaded from, to keep their case.
fn field_atom(name: &str, values: &[String], freeform_names: &[(String, String)]) -> Result<Option<Atom<'static>>> {
    Ok(if let Some(fourcc) = fourcc_rlookup(TEXT_ATOMS, name) {
        text_atom(AtomIdent::Fourcc(*fourcc), values)
    } else if name.starts_with("lyrics:") {
        // MP4 has a single lyrics atom.
        bail!("{name}: MP4 can only store lyrics without language or description");
    } else if let Some(fourcc) = fourcc_rlookup(BOOL_ATOMS, name) {
        let value = match values {
            [v] if v == "1" => true,
            [v] if v == "0" => false,
            _ => bail!("{name}: MP4 can only store 1 or 0"),
        };
        Some(Atom::new(AtomIdent::Fourcc(*fourcc), AtomData::Bool(value)))
    } else if let Some(fourcc) = fourcc_rlookup(INT_ATOMS, name) {
        let data = values
            .iter()
            .map(|v| {
                // iTunes stores these as signed 16-bit integers.
                let n: i16 = match parse_number(name, v) {
                    Ok(n) if n >= 0 => n,
                    _ => bail!("{name}: {v:?} is not a number from 0 to 32767"),
                };
                Ok(AtomData::Unknown {
                    code: DataType::BeSignedInteger,
                    data: n.to_be_bytes().to_vec(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Atom::from_collection(AtomIdent::Fourcc(*fourcc), data)
    } else if name == "musicip_fingerprint" {
        let values: Vec<String> = values.iter().map(|v| format!("{MUSICMAGIC_PREFIX}{v}")).collect();
        text_atom(freeform_ident("fingerprint"), &values)
    } else if let Some(default) = freeform_name(name) {
        let atom_name = freeform_names
            .iter()
            .find(|(field, _)| field == name)
            .map_or(default, |(_, atom)| atom.clone());
        text_atom(freeform_ident(&atom_name), values)
    } else if name.starts_with('~') {
        None
    } else {
        bail!("{name}: can't be saved in MP4");
    })
}

/// Updates the managed atoms from the metadata. Atoms whose fields are the
/// same in `original` and `metadata` are kept as lofty read them; the rest
/// are rebuilt. Fails if a value can't be stored in MP4.
pub fn update_ilst(ilst: &mut Ilst, original: &Metadata, metadata: &Metadata) -> Result<()> {
    let loaded = load_atoms(ilst);
    let unchanged = |name: &String| original.get(name) == metadata.get(name);

    // Which atoms to keep: unmapped ones, and those with unchanged fields.
    let keep: Vec<bool> = loaded
        .iter()
        .map(|(_, fields)| fields.as_ref().is_none_or(|f| f.iter().all(|(n, _)| unchanged(n))))
        .collect();
    let kept_fields: Vec<&String> = loaded
        .iter()
        .zip(&keep)
        .filter(|(_, keep)| **keep)
        .flat_map(|((_, fields), _)| fields.iter().flatten().map(|(n, _)| n))
        .collect();
    let kept_idents: Vec<AtomIdent<'static>> = loaded
        .iter()
        .zip(&keep)
        .filter(|(_, keep)| **keep)
        .map(|((atom, _), _)| atom.ident().clone().into_owned())
        .collect();
    let freeform_names: Vec<(String, String)> = loaded
        .iter()
        .filter_map(|(atom, fields)| match (atom.ident(), fields.as_deref()) {
            (AtomIdent::Freeform { name, .. }, Some([(field, _)])) => Some((field.clone(), name.to_string())),
            _ => None,
        })
        .collect();
    let is_kept = |name: &str| kept_fields.iter().any(|n| *n == name);

    let mut atoms: Vec<Atom<'static>> = Vec::new();
    let mut errors = Vec::new();
    for &(fourcc, number, total) in PAIR_ATOMS {
        if is_kept(number) || is_kept(total) {
            continue;
        }
        match pair_atom(fourcc, number, total, metadata) {
            Ok(atom) => atoms.extend(atom),
            Err(err) => errors.push(err.to_string()),
        }
    }
    for (name, values) in metadata.iter() {
        if values.is_empty() || is_kept(name) || PAIR_ATOMS.iter().any(|(_, n, t)| name == *n || name == *t) {
            continue;
        }
        match field_atom(name, values, &freeform_names) {
            Ok(Some(atom)) => {
                let ident = atom.ident();
                if kept_idents.iter().any(|i| i == ident) || atoms.iter().any(|a| a.ident() == ident) {
                    errors.push(format!("{name}: would be saved to the same MP4 atom as another field"));
                } else {
                    atoms.push(atom);
                }
            }
            Ok(None) => {}
            Err(err) => errors.push(err.to_string()),
        }
    }
    if !errors.is_empty() {
        bail!("{}", errors.join("; "));
    }

    drop(loaded);
    let mut index = 0;
    ilst.retain(|_| {
        index += 1;
        keep[index - 1]
    });
    for atom in atoms {
        ilst.insert(atom);
    }
    Ok(())
}

/// Works around lofty writing UTF-16 text as UTF-8 bytes with the UTF-16
/// type: such data is replaced by the raw UTF-16BE bytes. Fails for
/// repeated atoms, since lofty would merge them when putting them back.
pub fn fix_utf16(ilst: &mut Ilst) -> Result<()> {
    let idents: Vec<AtomIdent<'static>> = (&*ilst)
        .into_iter()
        .filter(|atom| atom.data().any(|d| matches!(d, AtomData::UTF16(_))))
        .map(|atom| atom.ident().clone().into_owned())
        .collect();
    for ident in &idents {
        if (&*ilst).into_iter().filter(|atom| atom.ident() == ident).count() > 1 {
            let name = match ident {
                AtomIdent::Fourcc(fourcc) => fourcc.iter().map(|&b| char::from(b)).collect(),
                AtomIdent::Freeform { mean, name } => format!("----:{mean}:{name}"),
            };
            bail!("{name}: can't save repeated atoms with UTF-16 text");
        }
    }
    for ident in idents {
        let removed: Vec<Atom<'static>> = ilst.remove(&ident).collect();
        for atom in removed {
            let data = atom
                .into_data()
                .map(|d| match d {
                    AtomData::UTF16(s) => AtomData::Unknown {
                        code: DataType::Utf16,
                        data: s.encode_utf16().flat_map(u16::to_be_bytes).collect(),
                    },
                    d => d,
                })
                .collect();
            ilst.insert(Atom::from_collection(ident.clone(), data).expect("atoms have data"));
        }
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

    fn set(m: &mut Metadata, name: &str, values: &[&str]) {
        m.set(name, values.iter().map(|v| v.to_string()).collect());
    }

    fn ilst(atoms: Vec<Atom<'static>>) -> Ilst {
        let mut ilst = Ilst::new();
        for atom in atoms {
            ilst.insert(atom);
        }
        ilst
    }

    fn round_trip(metadata: &Metadata) -> Metadata {
        let mut tag = Ilst::new();
        update_ilst(&mut tag, &Metadata::new(), metadata).unwrap();
        from_ilst(&tag)
    }

    fn save_error(metadata: &Metadata) -> String {
        update_ilst(&mut Ilst::new(), &Metadata::new(), metadata).unwrap_err().to_string()
    }

    /// Saves `metadata` over `tag`, which was loaded as `from_ilst(tag)`.
    fn save(tag: &mut Ilst, metadata: &Metadata) {
        let original = from_ilst(tag);
        update_ilst(tag, &original, metadata).unwrap();
    }

    fn freeform(name: &str, value: &str) -> Atom<'static> {
        Atom::new(freeform_ident(name), AtomData::UTF8(value.to_string()))
    }

    #[test]
    fn text_atoms() {
        let mut m = Metadata::new();
        set(&mut m, "title", &["Airbag"]);
        set(&mut m, "artist", &["A", "B"]);
        set(&mut m, "date", &["1997-05-21"]);
        assert_eq!(round_trip(&m), m);
    }

    #[test]
    fn numbers() {
        let mut m = Metadata::new();
        set(&mut m, "tracknumber", &["3"]);
        set(&mut m, "totaltracks", &["12"]);
        set(&mut m, "discnumber", &["1"]);
        set(&mut m, "bpm", &["120"]);
        set(&mut m, "compilation", &["1"]);
        assert_eq!(round_trip(&m), m);

        // Number 0 is loaded like Picard does, a total needs a number.
        let mut m = Metadata::new();
        set(&mut m, "tracknumber", &["0"]);
        assert_eq!(round_trip(&m), m);
        let mut m = Metadata::new();
        set(&mut m, "totaltracks", &["12"]);
        assert!(save_error(&m).contains("without tracknumber"));
        set(&mut m, "tracknumber", &["1"]);
        set(&mut m, "totaltracks", &["0"]);
        assert!(save_error(&m).contains("can't store 0"));
        set(&mut m, "totaltracks", &["12"]);
        set(&mut m, "tracknumber", &[" 3"]);
        assert!(save_error(&m).contains("not a number"));

        set(&mut m, "tracknumber", &["A1"]);
        assert!(save_error(&m).contains("not a number"));
        set(&mut m, "tracknumber", &["1", "2"]);
        assert!(save_error(&m).contains("one value"));

        let mut m = Metadata::new();
        set(&mut m, "bpm", &["40000"]);
        assert!(save_error(&m).contains("0 to 32767"));

        let mut m = Metadata::new();
        set(&mut m, "compilation", &["yes"]);
        assert!(save_error(&m).contains("1 or 0"));
    }

    #[test]
    fn freeform_atoms() {
        let tag = ilst(vec![
            freeform("MusicBrainz Track Id", "rec-id"),
            Atom::from_collection(
                freeform_ident("ARTISTS"),
                vec![AtomData::UTF8("A".into()), AtomData::UTF8("B".into())],
            )
            .unwrap(),
            freeform("replaygain_track_gain", "-1 dB"),
            freeform("My Custom", "x"),
            freeform("TITLE", "conflict"),
            freeform("fingerprint", "MusicMagic Fingerprintabc"),
        ]);
        let m = from_ilst(&tag);
        assert_eq!(values(&m, "musicbrainz_recordingid"), ["rec-id"]);
        assert_eq!(values(&m, "artists"), ["A", "B"]);
        assert_eq!(values(&m, "replaygain_track_gain"), ["-1 dB"]);
        assert_eq!(values(&m, "my custom"), ["x"]);
        assert_eq!(values(&m, "~mp4:TITLE"), ["conflict"]);
        assert_eq!(values(&m, "musicip_fingerprint"), ["abc"]);

        // Saving writes every atom back with the name it had.
        let mut saved = tag.clone();
        update_ilst(&mut saved, &Metadata::new(), &m).unwrap();
        let mut names: Vec<String> = (&saved)
            .into_iter()
            .filter_map(|a| match a.ident() {
                AtomIdent::Freeform { name, .. } => Some(name.to_string()),
                _ => None,
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["ARTISTS", "MusicBrainz Track Id", "My Custom", "TITLE", "fingerprint", "replaygain_track_gain"]
        );
        assert_eq!(from_ilst(&saved), m);
    }

    #[test]
    fn unmapped_atoms_are_kept() {
        let other = Atom::new(
            AtomIdent::Freeform {
                mean: Cow::Borrowed("com.example"),
                name: Cow::Borrowed("foo"),
            },
            AtomData::UTF8("bar".into()),
        );
        let binary = Atom::new(
            freeform_ident("binary"),
            AtomData::Unknown {
                code: DataType::Reserved,
                data: vec![0xff, 0xfe],
            },
        );
        let mut tag = ilst(vec![other.clone(), binary.clone(), freeform("MOOD", "happy")]);
        let m = from_ilst(&tag);
        assert_eq!(m.names().collect::<Vec<_>>(), ["mood"]);
        update_ilst(&mut tag, &m, &Metadata::new()).unwrap();
        assert_eq!((&tag).into_iter().count(), 2);
        assert!(tag.get(other.ident()).is_some());
        assert!(tag.get(binary.ident()).is_some());
    }

    #[test]
    fn unsupported_names() {
        let mut m = Metadata::new();
        set(&mut m, "performer:piano", &["Joe"]);
        assert!(save_error(&m).contains("can't be saved in MP4"));
        let mut m = Metadata::new();
        set(&mut m, "lyrics:eng", &["la"]);
        assert!(save_error(&m).contains("lyrics"));
    }

    #[test]
    fn case_variants() {
        let mut tag = ilst(vec![
            freeform("mood", "lower"),
            freeform("MOOD", "upper"),
            freeform("Foo", "a"),
            freeform("FOO", "b"),
            freeform("REPLAYGAIN_TRACK_GAIN", "1 dB"),
            freeform("replaygain_track_gain", "2 dB"),
            freeform("", "empty name"),
        ]);
        let m = from_ilst(&tag);
        assert_eq!(values(&m, "~mp4:mood"), ["lower"]);
        assert_eq!(values(&m, "mood"), ["upper"]);
        assert_eq!(values(&m, "foo"), ["a"]);
        assert_eq!(values(&m, "~mp4:FOO"), ["b"]);
        assert_eq!(values(&m, "replaygain_track_gain"), ["1 dB"]);
        assert_eq!(values(&m, "~mp4:replaygain_track_gain"), ["2 dB"]);
        assert_eq!(values(&m, "~mp4:"), ["empty name"]);

        // Changing every value saves each to the atom it came from.
        let mut changed = Metadata::new();
        for (name, values) in m.iter() {
            changed.set(name, values.iter().map(|v| format!("{v}!")).collect());
        }
        save(&mut tag, &changed);
        assert_eq!(from_ilst(&tag), changed);
        assert_eq!(tag.get(&freeform_ident("Foo")).map(|a| a.data().count()), Some(1));

        // Adding a field that would go to an existing atom fails.
        let mut m = from_ilst(&tag);
        set(&mut m, "~mp4:Foo", &["x"]);
        assert!(update_ilst(&mut tag.clone(), &from_ilst(&tag), &m).unwrap_err().to_string().contains("same MP4 atom"));
    }

    #[test]
    fn unchanged_atoms_are_kept() {
        let odd = |fourcc: &[u8; 4], code, data: Vec<u8>| {
            Atom::new(AtomIdent::Fourcc(*fourcc), AtomData::Unknown { code, data })
        };
        let mut tag = ilst(vec![
            Atom::new(AtomIdent::Fourcc(*b"tmpo"), AtomData::SignedInteger(-1)),
            odd(b"trkn", DataType::Reserved, vec![0, 0, 0, 3, 0, 0]),
            Atom::new(freeform_ident("LABEL"), AtomData::UTF8("label\0".into())),
            Atom::new(AtomIdent::Fourcc(*b"\xa9cmt"), AtomData::UTF16("comment".into())),
        ]);
        let before = tag.clone();
        let mut m = from_ilst(&tag);
        assert_eq!(values(&m, "bpm"), ["-1"]);
        assert_eq!(values(&m, "label"), ["label"]);
        set(&mut m, "title", &["New"]);
        save(&mut tag, &m);
        for atom in &before {
            assert_eq!(tag.get(atom.ident()), Some(atom));
        }
    }

    #[test]
    fn binary_typeless_data_is_not_text() {
        let atom = Atom::new(
            freeform_ident("Encoding Params"),
            AtomData::Unknown {
                code: DataType::Reserved,
                data: b"vers\0\0\0\x01".to_vec(),
            },
        );
        assert_eq!(from_ilst(&ilst(vec![atom])), Metadata::new());
    }

    #[test]
    fn utf16_is_written_as_utf16() {
        let mut tag = ilst(vec![Atom::new(AtomIdent::Fourcc(*b"desc"), AtomData::UTF16("hi".into()))]);
        fix_utf16(&mut tag).unwrap();
        let atom = tag.get(&AtomIdent::Fourcc(*b"desc")).unwrap();
        assert_eq!(
            atom.data().next(),
            Some(&AtomData::Unknown {
                code: DataType::Utf16,
                data: vec![0, b'h', 0, b'i']
            })
        );
    }
}
