# tuvok

tuvok is a music tagger for the terminal. It works on albums, one at a
time: you point it at a folder, it figures out which release the files
are, shows you how it matched them, and you review the tags before
anything is written. Then it saves, optionally moves the files into your
library, and quits.

It uses [AcoustID](https://acoustid.org/) fingerprints and
[MusicBrainz](https://musicbrainz.org/) data, and follows
[MusicBrainz Picard](https://picard.musicbrainz.org/) closely: the same
tag names and mappings for each format, the same release tags, and
Picard's tagger script for naming files. If you know Picard, the tags
tuvok writes should look familiar.

```
 tuvok import · 13 files · The Prodigy – Music for the Jilted Generation · 2004-08-23 · PL · CD · Sonic Record
┌ Tracks ──────────────────────────────────┐┌ Tags · 03 The Prodigy feat. Pop Will Eat Itself - Their Law.fla┐
│     1 ●●● Intro                   ← 01 Th││  title                       Their Law                         │
│     2 ●●● Break & Enter           ← 02 Th││  artist                      The Prodigy feat. Pop Will Eat Its│
│     3 ●●● Their Law               ← 03 Th││  album                       Music for the Jilted Generation   │
│     4 ●●● Full Throttle           ← 04 Th││  albumartist                 The Prodigy                       │
│     5 ●●● Voodoo People           ← 05 Th││  date                        2004-08-23                        │
│     6 ●●● Speedway (Theme From …  ← 06 Th││  originaldate                1994-07-04                        │
│     7 ●●● The Heat (The Energy)   ← 07 Th││  tracknumber                 3                                 │
│     8 ●●● Poison                  ← 08 Th││  totaltracks                 13                                │
│     9 ●●● No Good (Start the Da…  ← 09 Th││  discnumber                  1                                 │
│    10 ●●● One Love (edit)         ← 10 Th││  totaldiscs                  1                                 │
│    11 ●●● The Narcotic Suite: 3…  ← 11 Th││  genre                       Big Beat                          │
│    12 ●●● The Narcotic Suite: S…  ← 12 Th││  label                       Sonic Records                     │
│    13 ●●● The Narcotic Suite: C…  ← 13 Th││  catalognumber               SON 194                           │
│                                          ││  barcode                     5901844919426                     │
│                                          ││  releasecountry              PL                                │
└──────────────────────────────────────────┘│  albumartists                The Prodigy                       │
┌ Match · 3 Their Law ─────────────────────┐│  albumartistsort             Prodigy, The                      │
│ fingerprint                AcoustID 0.… ✓││  artists                     The Prodigy                       │
│ length        6:41         6:41         ✓││                              Pop Will Eat Itself               │
│ #             3            3            ✓││  artistsort                  Prodigy, The feat. Pop Will Eat It│
│ title         Their Law    Their Law    ✓││  bpm                         0                                 │
│ recording ID               same         ✓││  encodedby                   reference libFLAC 1.3.1 20141125  │
└──────────────────────────────────────────┘└────────────────────────────────────────────────────────────────┘
 space select · A all · Enter tags · r release · o open release · Tab switch · s save · q quit
```

On the left are the release's tracks, each with the file matched to it and
how good the match is. The pane below explains the match for the track
under the cursor. On the right are the tags that will be written.

## How it works

`tuvok import` fingerprints the files with
[Chromaprint](https://acoustid.org/chromaprint), looks them up on
AcoustID, and fetches the candidate releases from MusicBrainz. Each
candidate is scored by matching files to tracks one to one, using the
fingerprints, track lengths, track numbers and titles. The best release
is picked, but you can see the others and switch with `r`, which is
useful when an album came out in many editions. You can also paste a
MusicBrainz release or release group URL there.

Nothing is written until you save. Tags tuvok doesn't know (leftovers
from other taggers, like `ALBUM_ARTIST` or `TRACKC`) are marked for
removal on import, and you can keep any of them. Before saving, you get
an overview of what will happen to each file: which tags change and
where it goes.

With `--no-scan`, the files aren't fingerprinted. The release is the one
in their MusicBrainz tags, if they were tagged before; otherwise you
give it with `--release`, or paste its MusicBrainz URL when tuvok
starts. Files are then matched to tracks by their tags and lengths, and
you can match any of them by hand with `m`.

`tuvok edit` opens the same editor without the matching, for fixing tags
by hand.

## Installing

You need Rust. FLAC, MP3 and Ogg Vorbis files are fingerprinted by tuvok
itself; Opus and M4A files with Chromaprint's `fpcalc` (on Debian and
Ubuntu, the `libchromaprint-tools` package).

```
cargo install --path .
```

FLAC, Ogg Vorbis, Opus, MP3 and M4A files are supported.

## Usage

```
tuvok import ~/Downloads/Some\ Album/
tuvok import --release https://musicbrainz.org/release/... some/files/*.flac
tuvok import --copy --library ~/Music ~/Downloads/Some\ Album/
tuvok import --no-scan ~/Music/Some\ Artist/Some\ Album/
tuvok edit *.flac
```

The keys are shown at the bottom of the screen. The main ones:

| Key | |
| --- | --- |
| Tab | switch between tracks and tags |
| space, A | select files, select all (edits apply to all selected files) |
| e | edit a value |
| E | edit all values of a field, one per line |
| a, d, u | add a field, remove it, undo your change |
| r | choose another release |
| o | open the release on MusicBrainz |
| s | review and save |
| q | quit |

## Configuration

tuvok reads `~/.config/tuvok/config.toml` (or `$XDG_CONFIG_HOME/tuvok/`).
Everything is optional.

```toml
[acoustid]
# Your own API key from https://acoustid.org/api-key
user_key = "..."

[files]
# What saving does with the files: "off" (leave them), "rename" (in their
# folder), "move" or "copy" (into the library). Copies get the new tags,
# the originals are left alone.
mode = "move"
library = "~/Music"

# File naming, in Picard's tagger script. Without it, Picard's default
# script is used.
naming = '''
$if2(%albumartist%,%artist%)/
%album%$if(%originalyear%, \(%originalyear%\),)/
$if($gt(%totaldiscs%,1),Disc %discnumber%/,)
$num(%tracknumber%,2) $if(%_multiartist%,%artist% - ,)%title%
'''
```

`--files`, `--copy`, `--move` and `--library` override the `[files]`
settings for one run, and `TUVOK_ACOUSTID_USER_KEY` overrides the key.

## Development

```
cargo build
cargo test
cargo clippy --all-targets
```

`cargo build --no-default-features` builds tuvok without its own
fingerprinting, so that `fpcalc` fingerprints all files. In debug builds,
`tuvok compare-fingerprints PATHS...` compares tuvok's fingerprints with
fpcalc's.

tuvok is built on these crates:

- [lofty](https://crates.io/crates/lofty) reads and writes the tags
- [symphonia](https://crates.io/crates/symphonia) decodes audio, and
  [chromaprint-next](https://crates.io/crates/chromaprint-next)
  fingerprints it
- [ureq](https://crates.io/crates/ureq), [serde](https://crates.io/crates/serde)
  and [serde_json](https://crates.io/crates/serde_json) talk to AcoustID
  and MusicBrainz
- [ratatui](https://crates.io/crates/ratatui) and
  [ratatui-textarea](https://crates.io/crates/ratatui-textarea) draw the
  interface
- [pathfinding](https://crates.io/crates/pathfinding) matches files to
  tracks (Kuhn–Munkres), and [strsim](https://crates.io/crates/strsim)
  compares titles
- [unicode-normalization](https://crates.io/crates/unicode-normalization),
  [unicode-segmentation](https://crates.io/crates/unicode-segmentation)
  and [unicode-width](https://crates.io/crates/unicode-width) compare and
  lay out text
- [clap](https://crates.io/crates/clap) parses the command line,
  [toml](https://crates.io/crates/toml) the configuration, and
  [regex](https://crates.io/crates/regex) is used by the naming script
- [anyhow](https://crates.io/crates/anyhow) for errors, and
  [tempfile](https://crates.io/crates/tempfile) in tests

## License

GPL-2.0-or-later. See [COPYING](COPYING).
