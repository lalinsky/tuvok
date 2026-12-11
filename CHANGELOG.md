# Changelog

## 0.1.0 (2026-12-11)

The first release. Tuvok can:

- Import an album: fingerprint the files, look them up on AcoustID, and
  pick the best matching MusicBrainz release, scored by fingerprints,
  track lengths, track numbers and titles.
- Switch to another release, or to one pasted as a MusicBrainz release
  or release group URL.
- Match files to tracks by hand.
- Import without fingerprinting (`--no-scan`), using the release in the
  files' tags or one you give.
- Edit tags before saving, on one file or many, with Picard's tag names
  and mappings for FLAC, Ogg Vorbis, Opus, MP3 and M4A.
- Rename, move or copy the files into a library, named with Picard's
  tagger script, with an overview of the changes before saving.
- Edit tags by hand, without matching (`tuvok edit`).

Linux and macOS (Apple silicon) builds are published with each release,
and `install.sh` installs them along with fpcalc.
