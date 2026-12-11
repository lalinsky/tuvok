//! Known tag names, from MusicBrainz Picard's tag list (`picard/const/tags.py`).

/// Tag names and short descriptions.
pub const KNOWN_TAGS: &[(&str, &str)] = &[
    ("acoustid_fingerprint", "AcoustID Fingerprint"),
    ("acoustid_id", "AcoustID"),
    ("albumartist", "Album Artist"),
    ("albumartists", "Album Artists"),
    ("albumartistsort", "Album Artist Sort Order"),
    ("album", "Album"),
    ("albumsort", "Album Sort Order"),
    ("arranger", "Arranger"),
    ("artist", "Artist"),
    ("artists", "Artists"),
    ("artistsort", "Artist Sort Order"),
    ("asin", "ASIN"),
    ("barcode", "Barcode"),
    ("bpm", "BPM"),
    ("catalognumber", "Catalog Number"),
    ("comment", "Comment"),
    ("compilation", "Compilation (iTunes)"),
    ("composer", "Composer"),
    ("composersort", "Composer Sort Order"),
    ("conductor", "Conductor"),
    ("copyright", "Copyright"),
    ("date", "Date"),
    ("director", "Director"),
    ("discid", "FreeDB Disc ID"),
    ("discnumber", "Disc Number"),
    ("discsubtitle", "Disc Subtitle"),
    ("djmixer", "DJ-Mixer"),
    ("encodedby", "Encoded By"),
    ("encodersettings", "Encoder Settings"),
    ("engineer", "Engineer"),
    ("gapless", "Gapless Playback"),
    ("genre", "Genre"),
    ("grouping", "Grouping"),
    ("isrc", "ISRC"),
    ("itunes_cddb_1", "iTunes CDDB 1"),
    ("key", "Key"),
    ("label", "Record Label"),
    ("language", "Language"),
    ("license", "License"),
    ("lyricist", "Lyricist"),
    ("lyrics", "Lyrics"),
    ("media", "Media"),
    ("mixer", "Mixer"),
    ("mood", "Mood"),
    ("movement", "Movement"),
    ("movementnumber", "Movement Number"),
    ("movementtotal", "Movement Count"),
    ("musicbrainz_albumartistid", "Release Artist MBID"),
    ("musicbrainz_albumid", "Release MBID"),
    ("musicbrainz_artistid", "Artist MBID"),
    ("musicbrainz_discid", "MusicBrainz DiscID"),
    ("musicbrainz_originalalbumid", "Original Release MBID"),
    ("musicbrainz_originalartistid", "Original Artist MBID"),
    ("musicbrainz_recordingid", "Recording MBID"),
    ("musicbrainz_releasegroupid", "Release Group MBID"),
    ("musicbrainz_trackid", "Track MBID"),
    ("musicbrainz_workid", "Work MBID"),
    ("musicbrainz_composerid", "Composer MBID"),
    ("musicip_fingerprint", "MusicIP Fingerprint"),
    ("musicip_puid", "MusicIP PUID"),
    ("originalalbum", "Original Album"),
    ("originalartist", "Original Artist"),
    ("originaldate", "Original Release Date"),
    ("originalfilename", "Original Filename"),
    ("originalyear", "Original Year"),
    ("performer", "Performer"),
    ("podcast", "Podcast"),
    ("podcastcategory", "Podcast Category"),
    ("podcastdesc", "Podcast Description"),
    ("podcastid", "Podcast ID"),
    ("podcastkeywords", "Podcast Keywords"),
    ("podcasturl", "Podcast URL"),
    ("producer", "Producer"),
    ("r128_album_gain", "R128 Album Gain"),
    ("r128_track_gain", "R128 Track Gain"),
    ("releasecountry", "Release Country"),
    ("releasedate", "Release Date"),
    ("releasestatus", "Release Status"),
    ("releasetype", "Release Type"),
    ("remixer", "Remixer"),
    ("replaygain_album_gain", "ReplayGain Album Gain"),
    ("replaygain_album_peak", "ReplayGain Album Peak"),
    ("replaygain_album_range", "ReplayGain Album Range"),
    ("replaygain_reference_loudness", "ReplayGain Reference Loudness"),
    ("replaygain_track_gain", "ReplayGain Track Gain"),
    ("replaygain_track_peak", "ReplayGain Track Peak"),
    ("replaygain_track_range", "ReplayGain Track Range"),
    ("script", "Script"),
    ("show", "Show Name"),
    ("showmovement", "Show Work & Movement"),
    ("showsort", "Show Name Sort Order"),
    ("subtitle", "Subtitle"),
    ("syncedlyrics", "Synced Lyrics"),
    ("title", "Title"),
    ("titlesort", "Title Sort Order"),
    ("totaldiscs", "Total Discs"),
    ("totaltracks", "Total Tracks"),
    ("tracknumber", "Track Number"),
    ("website", "Artist Website"),
    ("work", "Work"),
    ("writer", "Writer"),
];

/// Short description of a tag, also for `name:description` variants such as
/// `performer:piano`.
pub fn description(name: &str) -> Option<&'static str> {
    let base = name.split_once(':').map_or(name, |(base, _)| base);
    KNOWN_TAGS
        .iter()
        .find(|(n, _)| *n == name || *n == base)
        .map(|(_, d)| *d)
}

/// Whether tuvok interprets the field, i.e. it's one of Picard's fields
/// (or a `name:description` variant of one). Other fields are kept as the
/// format stores them, under a raw name.
pub fn is_native(name: &str) -> bool {
    !name.starts_with('~') && description(name).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_fields() {
        assert!(is_native("albumartist"));
        assert!(is_native("comment:foo"));
        assert!(!is_native("album_artist"));
        assert!(!is_native("trackc"));
        assert!(!is_native("~id3:TXXX:albumartist"));
        assert!(!is_native("~mp4:foo"));
    }

    #[test]
    fn descriptions() {
        assert_eq!(description("albumartist"), Some("Album Artist"));
        assert_eq!(description("performer:piano"), Some("Performer"));
        assert_eq!(description("nonsense"), None);
    }
}
