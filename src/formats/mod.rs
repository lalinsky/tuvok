//! Reading and writing tags in the native formats.

pub mod id3;
pub mod mp4;
pub mod vorbis;

use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result, bail};
use lofty::config::{ParseOptions, ParsingMode, WriteOptions};
use lofty::file::{AudioFile, FileType};
use lofty::flac::FlacFile;
use lofty::id3::v2::Id3v2Tag;
use lofty::mp4::Mp4File;
use lofty::mpeg::MpegFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OpusFile, VorbisFile};
use lofty::probe::Probe;

use crate::metadata::Metadata;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Flac,
    OggVorbis,
    Opus,
    Mp3,
    Mp4,
}

impl Format {
    /// How a field tuvok doesn't interpret is stored in this format, e.g.
    /// `ALBUM_ARTIST` in Vorbis comments or `TXXX:foo` in ID3.
    pub fn stored_name(self, name: &str) -> String {
        match self {
            Format::Flac | Format::OggVorbis | Format::Opus => name.to_ascii_uppercase(),
            Format::Mp3 => format!("TXXX:{}", name.strip_prefix("~id3:TXXX:").unwrap_or(name)),
            Format::Mp4 => format!("----:{}", name.strip_prefix("~mp4:").unwrap_or(name)),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Format::Flac => "FLAC",
            Format::OggVorbis => "Ogg Vorbis",
            Format::Opus => "Opus",
            Format::Mp3 => "MP3",
            Format::Mp4 => "MP4",
        }
    }
}

/// How much of a file's tags must be read for it to load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// All of them, or the file fails to load, so that saving keeps what
    /// it doesn't change (but see the limitations of lofty in `id3`).
    Complete,
    /// What can be read. Data that can't, like a value that isn't valid
    /// text, is left out and is gone after saving. MP4 files are always
    /// read completely.
    Lenient,
}

impl Reading {
    fn mode(self) -> ParsingMode {
        match self {
            Reading::Complete => ParsingMode::Strict,
            Reading::Lenient => ParsingMode::BestAttempt,
        }
    }
}

/// Detects the format from the file contents.
pub fn detect(path: &Path) -> Result<Format> {
    let probe = Probe::open(path)?.guess_file_type()?;
    match probe.file_type() {
        Some(FileType::Flac) => Ok(Format::Flac),
        Some(FileType::Vorbis) => Ok(Format::OggVorbis),
        Some(FileType::Opus) => Ok(Format::Opus),
        Some(FileType::Mpeg) => Ok(Format::Mp3),
        Some(FileType::Mp4) => Ok(Format::Mp4),
        Some(other) => bail!("{other:?} files are not supported yet"),
        None => bail!("unknown file type"),
    }
}

pub fn load(path: &Path, reading: Reading) -> Result<(Format, Metadata)> {
    let format = detect(path)?;
    let metadata = match format {
        Format::Mp3 => load_mp3(path, reading),
        Format::Mp4 => load_mp4(path),
        _ => with_vorbis_comments(path, format, reading, |tag| {
            Ok(tag.map(|tag| vorbis::from_items(tag.items())).unwrap_or_default())
        }),
    }
    .with_context(|| format!("cannot read {}", path.display()))?;
    Ok((format, metadata))
}

/// Writes the metadata to the file. `original` is the metadata as it was
/// loaded, used to leave unchanged values alone where a format needs that.
/// `reading` must be how the file was loaded. The tags are written to a
/// copy that then replaces the file, so a failed write never leaves a
/// damaged file.
pub fn save(path: &Path, format: Format, reading: Reading, original: &Metadata, metadata: &Metadata) -> Result<()> {
    crate::fsutil::replace(path, |path| match format {
        Format::Mp3 => save_mp3(path, reading, original, metadata),
        Format::Mp4 => save_mp4(path, original, metadata),
        _ => save_vorbis(path, format, reading, metadata),
    })
    .with_context(|| format!("cannot write {}", path.display()))
}

/// Parse options for MP3. Implicit conversions are kept on, so ID3v2.3
/// `TYER`/`TDAT`/`TIME` are combined into `TDRC`.
fn mp3_parse_options(reading: Reading) -> ParseOptions {
    ParseOptions::new().parsing_mode(reading.mode())
}

fn load_mp3(path: &Path, reading: Reading) -> Result<Metadata> {
    let mut file = File::open(path)?;
    let mp3 = MpegFile::read_from(&mut file, mp3_parse_options(reading))?;
    Ok(mp3.id3v2().map(|tag| id3::from_frames(tag)).unwrap_or_default())
}

/// Updates the ID3v2 tag and writes it as ID3v2.4. ID3v1 and APE tags are
/// left as they are.
fn save_mp3(path: &Path, reading: Reading, original: &Metadata, metadata: &Metadata) -> Result<()> {
    let mut file = File::open(path)?;
    let mut mp3 = MpegFile::read_from(&mut file, mp3_parse_options(reading))?;
    drop(file);
    match mp3.id3v2_mut() {
        Some(tag) => id3::update_tag(tag, original, metadata)?,
        None => {
            let mut tag = Id3v2Tag::new();
            id3::update_tag(&mut tag, original, metadata)?;
            mp3.set_id3v2(tag);
        }
    }
    mp3.save_to_path(path, write_options())?;
    Ok(())
}

/// Atoms lofty can't parse would be dropped on saving, so they fail
/// loading instead. Implicit conversions would turn `gnre` into `©gen`.
fn mp4_parse_options() -> ParseOptions {
    parse_options().parsing_mode(ParsingMode::Strict)
}

fn load_mp4(path: &Path) -> Result<Metadata> {
    let mut file = File::open(path)?;
    let mp4 = Mp4File::read_from(&mut file, mp4_parse_options())?;
    Ok(mp4.ilst().map(mp4::from_ilst).unwrap_or_default())
}

/// Updates the `ilst` atom. Atoms outside the mapping are kept.
fn save_mp4(path: &Path, original: &Metadata, metadata: &Metadata) -> Result<()> {
    let mut file = File::open(path)?;
    let mut m4a = Mp4File::read_from(&mut file, mp4_parse_options())?;
    drop(file);
    let mut ilst = m4a.ilst().cloned().unwrap_or_default();
    mp4::update_ilst(&mut ilst, original, metadata)?;
    mp4::fix_utf16(&mut ilst)?;
    m4a.set_ilst(ilst);
    m4a.save_to_path(path, write_options())?;
    Ok(())
}

fn parse_options() -> ParseOptions {
    ParseOptions::new().implicit_conversions(false)
}

fn write_options() -> WriteOptions {
    WriteOptions::new()
}

fn with_vorbis_comments<T>(
    path: &Path,
    format: Format,
    reading: Reading,
    f: impl FnOnce(Option<&VorbisComments>) -> Result<T>,
) -> Result<T> {
    let mut file = File::open(path)?;
    let options = parse_options().parsing_mode(reading.mode());
    match format {
        Format::Flac => f(FlacFile::read_from(&mut file, options)?.vorbis_comments()),
        Format::OggVorbis => f(Some(VorbisFile::read_from(&mut file, options)?.vorbis_comments())),
        Format::Opus => f(Some(OpusFile::read_from(&mut file, options)?.vorbis_comments())),
        Format::Mp3 | Format::Mp4 => unreachable!("not a Vorbis comment format"),
    }
}

/// Replaces all items of the tag with the metadata, except for preserved keys.
/// Pictures are kept as they are.
fn update_vorbis_comments(tag: &mut VorbisComments, metadata: &Metadata) {
    let preserved: Vec<_> = tag
        .take_items()
        .filter(|(key, _)| vorbis::is_preserved(key))
        .collect();
    for (key, value) in preserved.into_iter().chain(vorbis::to_items(metadata)) {
        tag.push(key, value);
    }
}

fn save_vorbis(path: &Path, format: Format, reading: Reading, metadata: &Metadata) -> Result<()> {
    let mut file = File::open(path)?;
    let options = parse_options().parsing_mode(reading.mode());
    match format {
        Format::Flac => {
            let mut flac = FlacFile::read_from(&mut file, options)?;
            match flac.vorbis_comments_mut() {
                Some(tag) => update_vorbis_comments(tag, metadata),
                None => {
                    let mut tag = VorbisComments::new();
                    update_vorbis_comments(&mut tag, metadata);
                    flac.set_vorbis_comments(tag);
                }
            }
            drop(file);
            flac.save_to_path(path, write_options())?;
        }
        Format::OggVorbis => {
            let mut ogg = VorbisFile::read_from(&mut file, options)?;
            update_vorbis_comments(ogg.vorbis_comments_mut(), metadata);
            drop(file);
            ogg.save_to_path(path, write_options())?;
        }
        Format::Opus => {
            let mut opus = OpusFile::read_from(&mut file, options)?;
            update_vorbis_comments(opus.vorbis_comments_mut(), metadata);
            drop(file);
            opus.save_to_path(path, write_options())?;
        }
        Format::Mp3 | Format::Mp4 => unreachable!("not a Vorbis comment format"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::ogg::OggPictureStorage;
    use std::path::PathBuf;

    fn copy_fixture(name: &str) -> (tempfile::TempDir, PathBuf) {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name);
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join(name);
        std::fs::copy(src, &dst).unwrap();
        (dir, dst)
    }

    fn values(m: &Metadata, name: &str) -> Vec<String> {
        m.get(name).map(<[String]>::to_vec).unwrap_or_default()
    }

    fn round_trip(name: &str, expected_format: Format) {
        let (_dir, path) = copy_fixture(name);

        let (format, mut metadata) = load(&path, Reading::Complete).unwrap();
        let original = metadata.clone();
        assert_eq!(format, expected_format);
        assert_eq!(values(&metadata, "title"), ["Airbag"]);
        assert_eq!(values(&metadata, "totaltracks"), ["12"]);
        assert_eq!(values(&metadata, "performer:vocals"), ["Thom Yorke"]);
        assert_eq!(values(&metadata, "musicbrainz_recordingid"), ["6e0ba4a2-0000-0000-0000-000000000000"]);
        assert_eq!(values(&metadata, "customkey"), ["custom"]);

        metadata.set("title", vec!["Paranoid Android".into()]);
        metadata.set("artists", vec!["A".into(), "B".into()]);
        metadata.remove("customkey");
        save(&path, format, Reading::Complete, &original, &metadata).unwrap();

        let (_, reloaded) = load(&path, Reading::Complete).unwrap();
        assert_eq!(reloaded, metadata);
        assert_eq!(values(&reloaded, "customkey"), Vec::<String>::new());
    }

    #[test]
    fn round_trip_flac() {
        round_trip("test.flac", Format::Flac);
    }

    #[test]
    fn round_trip_ogg_vorbis() {
        round_trip("test.ogg", Format::OggVorbis);
    }

    #[test]
    fn round_trip_opus() {
        round_trip("test.opus", Format::Opus);
    }

    fn mp3_round_trip(name: &str, artists: &[&str]) {
        let (_dir, path) = copy_fixture(name);

        let (format, mut metadata) = load(&path, Reading::Complete).unwrap();
        let original = metadata.clone();
        assert_eq!(format, Format::Mp3);
        assert_eq!(values(&metadata, "title"), ["Airbag"]);
        assert_eq!(values(&metadata, "artists"), artists);
        assert_eq!(values(&metadata, "tracknumber"), ["1"]);
        assert_eq!(values(&metadata, "totaltracks"), ["12"]);
        assert_eq!(values(&metadata, "date"), ["1997-05-21"]);
        assert_eq!(values(&metadata, "musicbrainz_albumid"), ["album-id"]);
        assert_eq!(values(&metadata, "musicbrainz_recordingid"), ["6e0ba4a2-0000-0000-0000-000000000000"]);
        assert_eq!(values(&metadata, "performer:vocals"), ["Thom Yorke"]);
        assert_eq!(values(&metadata, "producer"), ["Nigel Godrich"]);
        assert_eq!(values(&metadata, "comment"), ["A comment"]);
        assert_eq!(values(&metadata, "lyrics:eng"), ["Line one\nLine two"]);
        assert_eq!(values(&metadata, "CUSTOMKEY"), ["custom"]);

        metadata.set("title", vec!["Paranoid Android".into()]);
        metadata.set("genre", vec!["Rock".into(), "Alternative".into()]);
        metadata.set("totaldiscs", vec!["2".into()]);
        metadata.set("discnumber", vec!["1".into()]);
        metadata.remove("CUSTOMKEY");
        save(&path, format, Reading::Complete, &original, &metadata).unwrap();

        let (_, reloaded) = load(&path, Reading::Complete).unwrap();
        assert_eq!(reloaded, metadata);

        // Frames outside the mapping are kept, and the tag is ID3v2.4.
        let mut file = File::open(&path).unwrap();
        let mp3 = MpegFile::read_from(&mut file, mp3_parse_options(Reading::Complete)).unwrap();
        let tag = mp3.id3v2().unwrap();
        for id in ["APIC", "POPM", "PRIV"] {
            assert!(tag.iter().any(|f| f.id_str() == id), "{id} missing");
        }
        assert_eq!(tag.original_version(), lofty::id3::v2::Id3v2Version::V4);
    }

    #[test]
    fn round_trip_mp4() {
        let (_dir, path) = copy_fixture("test.m4a");

        let (format, mut metadata) = load(&path, Reading::Complete).unwrap();
        let original = metadata.clone();
        assert_eq!(format, Format::Mp4);
        assert_eq!(values(&metadata, "title"), ["Airbag"]);
        assert_eq!(values(&metadata, "artists"), ["A", "B"]);
        assert_eq!(values(&metadata, "tracknumber"), ["1"]);
        assert_eq!(values(&metadata, "totaltracks"), ["12"]);
        assert_eq!(values(&metadata, "discnumber"), ["1"]);
        assert_eq!(values(&metadata, "totaldiscs"), ["1"]);
        assert_eq!(values(&metadata, "bpm"), ["120"]);
        assert_eq!(values(&metadata, "compilation"), ["0"]);
        assert_eq!(values(&metadata, "date"), ["1997-05-21"]);
        assert_eq!(values(&metadata, "lyrics"), ["Line one\nLine two"]);
        assert_eq!(values(&metadata, "musicbrainz_albumid"), ["album-id"]);
        assert_eq!(values(&metadata, "replaygain_track_gain"), ["-1.00 dB"]);
        assert_eq!(values(&metadata, "customkey"), ["custom"]);

        metadata.set("title", vec!["Paranoid Android".into()]);
        metadata.set("genre", vec!["Rock".into(), "Alternative".into()]);
        metadata.set("tracknumber", vec!["2".into()]);
        metadata.set("bpm", vec!["90".into()]);
        metadata.set("customkey", vec!["changed".into()]);
        metadata.remove("artists");
        save(&path, format, Reading::Complete, &original, &metadata).unwrap();

        let (_, reloaded) = load(&path, Reading::Complete).unwrap();
        assert_eq!(reloaded, metadata);

        // Atoms outside the mapping are kept, and freeform names keep their case.
        let mut file = File::open(&path).unwrap();
        let mp4 = Mp4File::read_from(&mut file, mp4_parse_options()).unwrap();
        let ilst = mp4.ilst().unwrap();
        assert_eq!(ilst.pictures().map(|p| p.count()), Some(1));
        let freeform: Vec<String> = ilst
            .into_iter()
            .filter_map(|a| match a.ident() {
                lofty::mp4::AtomIdent::Freeform { mean, name } => Some(format!("{mean}:{name}")),
                _ => None,
            })
            .collect();
        for name in [
            "com.example:foo",
            "com.apple.iTunes:CUSTOMKEY",
            "com.apple.iTunes:replaygain_track_gain",
            "com.apple.iTunes:MusicBrainz Album Id",
        ] {
            assert!(freeform.iter().any(|n| n == name), "{name} missing in {freeform:?}");
        }
        assert!(!freeform.iter().any(|n| n.ends_with(":ARTISTS")));
    }

    #[test]
    fn round_trip_mp3() {
        mp3_round_trip("test.mp3", &["A", "B"]);
    }

    #[test]
    fn round_trip_mp3_id3v23() {
        // ID3v2.3 has no multi-value separator; mutagen joins with "/".
        mp3_round_trip("test-v23.mp3", &["A/B"]);
    }

    #[test]
    fn flac_pictures_are_preserved() {
        let (_dir, path) = copy_fixture("test.flac");
        let read_pictures = |path: &Path| {
            let mut file = File::open(path).unwrap();
            FlacFile::read_from(&mut file, parse_options()).unwrap().pictures().len()
        };
        assert_eq!(read_pictures(&path), 1);

        let (format, mut metadata) = load(&path, Reading::Complete).unwrap();
        let original = metadata.clone();
        metadata.set("title", vec!["Changed".into()]);
        save(&path, format, Reading::Complete, &original, &metadata).unwrap();
        assert_eq!(read_pictures(&path), 1);
    }

    #[test]
    fn unreadable_value_fails_complete_reading() {
        let (_dir, path) = copy_fixture("test.flac");
        // A value that isn't valid UTF-8, of the same length.
        let mut data = std::fs::read(&path).unwrap();
        let at = data.windows(16).position(|w| w == b"CUSTOMKEY=custom").unwrap();
        data[at + 10] = 0xff;
        std::fs::write(&path, data).unwrap();

        assert!(load(&path, Reading::Complete).is_err());
        let (format, metadata) = load(&path, Reading::Lenient).unwrap();
        assert_eq!(values(&metadata, "title"), ["Airbag"]);
        assert_eq!(values(&metadata, "customkey"), Vec::<String>::new());
        save(&path, format, Reading::Lenient, &metadata, &metadata).unwrap();
        let (_, reloaded) = load(&path, Reading::Complete).unwrap();
        assert_eq!(values(&reloaded, "title"), ["Airbag"]);
        assert!(!std::fs::read(&path).unwrap().windows(9).any(|w| w == b"CUSTOMKEY"));
    }
}
