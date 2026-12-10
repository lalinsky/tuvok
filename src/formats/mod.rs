//! Reading and writing tags in the native formats.

pub mod vorbis;

use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result, bail};
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{AudioFile, FileType};
use lofty::flac::FlacFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OpusFile, VorbisFile};
use lofty::probe::Probe;

use crate::metadata::Metadata;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Flac,
    OggVorbis,
    Opus,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Flac => "FLAC",
            Format::OggVorbis => "Ogg Vorbis",
            Format::Opus => "Opus",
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
        Some(other) => bail!("{other:?} files are not supported yet"),
        None => bail!("unknown file type"),
    }
}

pub fn load(path: &Path) -> Result<(Format, Metadata)> {
    let format = detect(path)?;
    let metadata = with_vorbis_comments(path, format, |tag| {
        Ok(tag.map(|tag| vorbis::from_items(tag.items())).unwrap_or_default())
    })
    .with_context(|| format!("cannot read {}", path.display()))?;
    Ok((format, metadata))
}

pub fn save(path: &Path, format: Format, metadata: &Metadata) -> Result<()> {
    save_vorbis(path, format, metadata).with_context(|| format!("cannot write {}", path.display()))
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
    f: impl FnOnce(Option<&VorbisComments>) -> Result<T>,
) -> Result<T> {
    let mut file = File::open(path)?;
    match format {
        Format::Flac => f(FlacFile::read_from(&mut file, parse_options())?.vorbis_comments()),
        Format::OggVorbis => f(Some(VorbisFile::read_from(&mut file, parse_options())?.vorbis_comments())),
        Format::Opus => f(Some(OpusFile::read_from(&mut file, parse_options())?.vorbis_comments())),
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

fn save_vorbis(path: &Path, format: Format, metadata: &Metadata) -> Result<()> {
    let mut file = File::open(path)?;
    match format {
        Format::Flac => {
            let mut flac = FlacFile::read_from(&mut file, parse_options())?;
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
            let mut ogg = VorbisFile::read_from(&mut file, parse_options())?;
            update_vorbis_comments(ogg.vorbis_comments_mut(), metadata);
            drop(file);
            ogg.save_to_path(path, write_options())?;
        }
        Format::Opus => {
            let mut opus = OpusFile::read_from(&mut file, parse_options())?;
            update_vorbis_comments(opus.vorbis_comments_mut(), metadata);
            drop(file);
            opus.save_to_path(path, write_options())?;
        }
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

        let (format, mut metadata) = load(&path).unwrap();
        assert_eq!(format, expected_format);
        assert_eq!(values(&metadata, "title"), ["Airbag"]);
        assert_eq!(values(&metadata, "totaltracks"), ["12"]);
        assert_eq!(values(&metadata, "performer:vocals"), ["Thom Yorke"]);
        assert_eq!(values(&metadata, "musicbrainz_recordingid"), ["6e0ba4a2-0000-0000-0000-000000000000"]);
        assert_eq!(values(&metadata, "customkey"), ["custom"]);

        metadata.set("title", vec!["Paranoid Android".into()]);
        metadata.set("artists", vec!["A".into(), "B".into()]);
        metadata.remove("customkey");
        save(&path, format, &metadata).unwrap();

        let (_, reloaded) = load(&path).unwrap();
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

    #[test]
    fn flac_pictures_are_preserved() {
        let (_dir, path) = copy_fixture("test.flac");
        let read_pictures = |path: &Path| {
            let mut file = File::open(path).unwrap();
            FlacFile::read_from(&mut file, parse_options()).unwrap().pictures().len()
        };
        assert_eq!(read_pictures(&path), 1);

        let (format, mut metadata) = load(&path).unwrap();
        metadata.set("title", vec!["Changed".into()]);
        save(&path, format, &metadata).unwrap();
        assert_eq!(read_pictures(&path), 1);
    }
}
