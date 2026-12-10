//! Tags for a track of a MusicBrainz release.
//!
//! Follows Picard's `mbjson.py` with its default settings. Not yet
//! included: relationships (composer, performers, ...), works, genres and
//! artist aliases.

use crate::metadata::Metadata;

use super::musicbrainz::{ArtistCredit, Medium, Release, Track};

struct Credits {
    name: String,
    sort_name: String,
    names: Vec<String>,
    ids: Vec<String>,
}

fn credits(credit: &[ArtistCredit]) -> Credits {
    let mut c = Credits {
        name: String::new(),
        sort_name: String::new(),
        names: Vec::new(),
        ids: Vec::new(),
    };
    for part in credit {
        c.name.push_str(&part.name);
        c.name.push_str(&part.joinphrase);
        // Like Picard, fall back to the credited name.
        let sort_name = if part.artist.sort_name.is_empty() { &part.name } else { &part.artist.sort_name };
        c.sort_name.push_str(sort_name);
        c.sort_name.push_str(&part.joinphrase);
        c.names.push(part.name.clone());
        c.ids.push(part.artist.id.clone());
    }
    c
}

/// Sets a field if the value isn't empty.
fn set(m: &mut Metadata, name: &str, value: impl Into<String>) {
    let value = value.into();
    if !value.is_empty() {
        m.set(name, vec![value]);
    }
}

fn set_all(m: &mut Metadata, name: &str, values: Vec<String>) {
    let values: Vec<String> = values.into_iter().filter(|v| !v.is_empty()).collect();
    if !values.is_empty() {
        m.set(name, values);
    }
}

fn opt(value: &Option<String>) -> String {
    value.clone().unwrap_or_default()
}

fn unique(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in values {
        if !value.is_empty() && !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

/// MusicBrainz's "Various Artists".
const VARIOUS_ARTISTS_ID: &str = "89ad4ac3-39f7-470e-963a-56509c546377";

/// Fields `track_metadata` is responsible for. When a release doesn't
/// provide one, it is removed, so nothing stale from an earlier tagging is
/// left behind.
pub const MANAGED_FIELDS: &[&str] = &[
    "album",
    "musicbrainz_albumid",
    "date",
    "releasecountry",
    "barcode",
    "asin",
    "releasestatus",
    "script",
    "albumartist",
    "albumartistsort",
    "albumartists",
    "musicbrainz_albumartistid",
    "label",
    "catalognumber",
    "compilation",
    "musicbrainz_releasegroupid",
    "releasetype",
    "originaldate",
    "originalyear",
    "totaldiscs",
    "discnumber",
    "media",
    "discsubtitle",
    "totaltracks",
    "title",
    "tracknumber",
    "musicbrainz_trackid",
    "musicbrainz_recordingid",
    "artist",
    "artistsort",
    "artists",
    "musicbrainz_artistid",
    "isrc",
];

/// Applies the tags for a track over a file's tags: managed fields are set
/// or removed. When the release changes, the disc ID of the old one is
/// removed too. Other fields are kept.
pub fn apply(metadata: &mut Metadata, tags: &Metadata) {
    if metadata.get("musicbrainz_albumid") != tags.get("musicbrainz_albumid") {
        metadata.remove("musicbrainz_discid");
    }
    for name in MANAGED_FIELDS {
        match tags.get(name) {
            Some(values) => metadata.set(name, values.to_vec()),
            None => metadata.remove(name),
        }
    }
}

/// The tags for one track of a release.
pub fn track_metadata(release: &Release, medium: &Medium, track: &Track) -> Metadata {
    let mut m = Metadata::new();

    // Release.
    set(&mut m, "album", &release.title);
    set(&mut m, "musicbrainz_albumid", &release.id);
    set(&mut m, "date", opt(&release.date));
    set(&mut m, "releasecountry", opt(&release.country));
    set(&mut m, "barcode", opt(&release.barcode));
    set(&mut m, "asin", opt(&release.asin));
    set(&mut m, "releasestatus", opt(&release.status).to_lowercase());
    if let Some(text) = &release.text_representation {
        set(&mut m, "script", opt(&text.script));
    }
    let album_artist = credits(&release.artist_credit);
    set(&mut m, "albumartist", album_artist.name);
    set(&mut m, "albumartistsort", album_artist.sort_name);
    set_all(&mut m, "albumartists", album_artist.names);
    if album_artist.ids.iter().any(|id| id == VARIOUS_ARTISTS_ID) {
        set(&mut m, "compilation", "1");
    }
    set_all(&mut m, "musicbrainz_albumartistid", album_artist.ids);
    set_all(
        &mut m,
        "label",
        unique(release.label_info.iter().filter_map(|l| l.label.as_ref()).map(|l| l.name.clone())),
    );
    set_all(
        &mut m,
        "catalognumber",
        unique(release.label_info.iter().filter_map(|l| l.catalog_number.clone())),
    );

    // Release group.
    let group = &release.release_group;
    set(&mut m, "musicbrainz_releasegroupid", &group.id);
    let types = group
        .primary_type
        .iter()
        .chain(&group.secondary_types)
        .map(|t| t.to_lowercase())
        .collect();
    set_all(&mut m, "releasetype", types);
    if let Some(date) = group.first_release_date.as_deref().filter(|d| !d.is_empty()) {
        set(&mut m, "originaldate", date);
        set(&mut m, "originalyear", date.chars().take(4).collect::<String>());
    }

    // Medium.
    set(&mut m, "totaldiscs", release.media.len().to_string());
    set(&mut m, "discnumber", medium.position.to_string());
    set(&mut m, "media", opt(&medium.format));
    set(&mut m, "discsubtitle", opt(&medium.title));
    let total = medium.track_count + u32::from(medium.pregap.is_some());
    if total > 0 {
        set(&mut m, "totaltracks", total.to_string());
    }

    // Track and recording.
    set(&mut m, "title", &track.title);
    set(&mut m, "tracknumber", track.position.to_string());
    set(&mut m, "musicbrainz_trackid", &track.id);
    set(&mut m, "musicbrainz_recordingid", &track.recording.id);
    let artist = credits(&track.artist_credit);
    set(&mut m, "artist", artist.name);
    set(&mut m, "artistsort", artist.sort_name);
    set_all(&mut m, "artists", artist.names);
    set_all(&mut m, "musicbrainz_artistid", artist.ids);
    set_all(&mut m, "isrc", track.recording.isrcs.clone());

    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> Release {
        serde_json::from_str(
            r#"{
            "id": "rel", "title": "Album", "status": "Official", "date": "1994-07-04",
            "country": "GB", "barcode": "", "asin": null,
            "artist-credit": [
                {"name": "A", "joinphrase": " & ", "artist": {"id": "a1", "name": "A", "sort-name": "A, The"}},
                {"name": "B", "joinphrase": "", "artist": {"id": "b1", "name": "Bee", "sort-name": "Bee"}}
            ],
            "label-info": [
                {"catalog-number": "CAT 1", "label": {"name": "XL"}},
                {"catalog-number": "CAT 1", "label": {"name": "XL"}}
            ],
            "release-group": {"id": "rg", "primary-type": "Album", "secondary-types": ["Live"],
                              "first-release-date": "1994-07-01"},
            "text-representation": {"language": "eng", "script": "Latn"},
            "media": [{"position": 1, "format": "CD", "title": "", "track-count": 2, "tracks": [
                {"id": "t1", "position": 1, "number": "1", "title": "Intro", "length": 46000,
                 "artist-credit": [{"name": "A", "joinphrase": "", "artist": {"id": "a1", "name": "A", "sort-name": "A, The"}}],
                 "recording": {"id": "r1", "title": "Intro", "isrcs": ["GBAAA9400001"]}}
            ]}]
        }"#,
        )
        .unwrap()
    }

    fn values<'a>(m: &'a Metadata, name: &str) -> Vec<&'a str> {
        m.get(name)
            .map(|v| v.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    #[test]
    fn track_tags() {
        let release = release();
        let medium = &release.media[0];
        let m = track_metadata(&release, medium, &medium.tracks[0]);
        assert_eq!(values(&m, "album"), ["Album"]);
        assert_eq!(values(&m, "albumartist"), ["A & B"]);
        assert_eq!(values(&m, "albumartistsort"), ["A, The & Bee"]);
        assert_eq!(values(&m, "albumartists"), ["A", "B"]);
        assert_eq!(values(&m, "musicbrainz_albumartistid"), ["a1", "b1"]);
        assert_eq!(values(&m, "releasestatus"), ["official"]);
        assert_eq!(values(&m, "releasetype"), ["album", "live"]);
        assert_eq!(values(&m, "originaldate"), ["1994-07-01"]);
        assert_eq!(values(&m, "originalyear"), ["1994"]);
        assert_eq!(values(&m, "label"), ["XL"]);
        assert_eq!(values(&m, "catalognumber"), ["CAT 1"]);
        assert_eq!(values(&m, "script"), ["Latn"]);
        assert_eq!(values(&m, "media"), ["CD"]);
        assert_eq!(values(&m, "totaldiscs"), ["1"]);
        assert_eq!(values(&m, "totaltracks"), ["2"]);
        assert_eq!(values(&m, "title"), ["Intro"]);
        assert_eq!(values(&m, "tracknumber"), ["1"]);
        assert_eq!(values(&m, "artist"), ["A"]);
        assert_eq!(values(&m, "musicbrainz_recordingid"), ["r1"]);
        assert_eq!(values(&m, "isrc"), ["GBAAA9400001"]);
        // Not a Various Artists release.
        assert!(m.get("compilation").is_none());
        // Empty values aren't set.
        assert!(m.get("barcode").is_none());
        assert!(m.get("barcode").is_none());
        assert!(m.get("asin").is_none());
        assert!(m.get("discsubtitle").is_none());
    }

    #[test]
    fn stale_fields_are_removed() {
        let release = release();
        let medium = &release.media[0];
        let tags = track_metadata(&release, medium, &medium.tracks[0]);
        let mut file = Metadata::new();
        for (name, value) in [
            ("barcode", "old"),
            ("discsubtitle", "Bonus Disc"),
            ("compilation", "1"),
            ("musicbrainz_discid", "olddisc"),
            ("musicbrainz_albumid", "oldrel"),
            ("genre", "Big Beat"),
        ] {
            file.set(name, vec![value.into()]);
        }
        apply(&mut file, &tags);
        for name in ["barcode", "discsubtitle", "compilation", "musicbrainz_discid"] {
            assert!(file.get(name).is_none(), "{name} kept");
        }
        assert_eq!(values(&file, "musicbrainz_albumid"), ["rel"]);
        assert_eq!(values(&file, "genre"), ["Big Beat"]);
    }
}
