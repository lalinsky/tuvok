//! Fingerprinting audio files: decoded with Symphonia and fingerprinted
//! with chromaprint-next where the format allows, with `fpcalc` otherwise.
//! Without the `builtin-fingerprint` feature, `fpcalc` does all.
//!
//! The fingerprints aren't always bit-identical to fpcalc's: fpcalc has
//! FFmpeg's swresample downmix and resample the audio to 11025 Hz, while
//! chromaprint-next does it with Chromaprint's own resampler. On 16-bit
//! FLAC and MP3 about half come out identical, and the rest differ by a
//! few bits of ~30000, which doesn't matter for AcoustID.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
#[cfg(feature = "builtin-fingerprint")]
use chromaprint::{Algorithm, Fingerprinter};
#[cfg(feature = "builtin-fingerprint")]
use symphonia::core::{
    audio::GenericAudioBufferRef,
    codecs::audio::AudioDecoderOptions,
    errors::Error,
    formats::{TrackType, probe::Hint},
    io::MediaSourceStream,
};

use super::acoustid::Fingerprint;

/// How much of a file is fingerprinted, like fpcalc's default.
#[cfg(feature = "builtin-fingerprint")]
const MAX_SECONDS: usize = 120;
/// A damaged file is fingerprinted when at least this much of it
/// decodes.
#[cfg(feature = "builtin-fingerprint")]
const MIN_SECONDS: usize = 10;

/// Fingerprints a file, itself when it can decode the format, and with
/// fpcalc when it can't.
#[cfg(feature = "builtin-fingerprint")]
pub fn fingerprint(path: &Path) -> Result<Fingerprint> {
    match builtin(path)? {
        Some(fingerprint) => Ok(fingerprint),
        None => fpcalc(path).context("tuvok can't decode this file itself"),
    }
}

/// Fingerprints a file with fpcalc.
#[cfg(not(feature = "builtin-fingerprint"))]
pub fn fingerprint(path: &Path) -> Result<Fingerprint> {
    fpcalc(path)
}

/// Decodes the start of a file and fingerprints it; `None` when the
/// format or codec isn't supported, or nothing could be decoded, for
/// fpcalc to try.
#[cfg(feature = "builtin-fingerprint")]
pub fn builtin(path: &Path) -> Result<Option<Fingerprint>> {
    let file = std::fs::File::open(path).context("cannot open the file")?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
    }
    let mut format = match symphonia::default::get_probe().probe(&hint, stream, Default::default(), Default::default()) {
        Ok(format) => format,
        Err(Error::Unsupported(_)) => return Ok(None),
        Err(err) => return Err(err).context("cannot read the audio"),
    };
    let Some(track) = format.default_track(TrackType::Audio) else {
        bail!("no audio in the file");
    };
    let track_id = track.id;
    let Some(params) = track.codec_params.as_ref().and_then(|p| p.audio()) else {
        return Ok(None);
    };
    let mut decoder = match symphonia::default::get_codecs().make_audio_decoder(params, &AudioDecoderOptions::default()) {
        Ok(decoder) => decoder,
        Err(Error::Unsupported(_)) => return Ok(None),
        Err(err) => return Err(err).context("cannot decode the audio"),
    };

    let mut fingerprinter = Fingerprinter::new(Algorithm::default());
    // The format of the audio, once it's known, and how many samples are
    // still to be fingerprinted.
    let mut spec: Option<(u32, usize)> = None;
    let mut remaining = 0;
    let mut samples: Vec<i16> = Vec::new();
    let mut floats: Vec<f32> = Vec::new();
    // Why decoding stopped early, if it did.
    let mut damaged = None;
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(err) => {
                damaged = Some(err);
                break;
            }
        };
        if packet.track_id != track_id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(audio) => audio,
            Err(Error::DecodeError(_)) => continue,
            // Some streams turn out unsupported only when decoded.
            Err(Error::Unsupported(_)) if spec.is_none() => return Ok(None),
            Err(err) => {
                damaged = Some(err);
                break;
            }
        };
        let this = (audio.spec().rate(), audio.spec().channels().count());
        match spec {
            None => {
                fingerprinter.start(this.0, this.1 as u16)?;
                remaining = MAX_SECONDS * this.0 as usize * this.1;
                spec = Some(this);
            }
            // The audio changes format, as chained Ogg streams can; unlike
            // fpcalc, tuvok stops there, and what came before is enough.
            Some(spec) if spec != this => break,
            Some(_) => {}
        }
        samples.resize(audio.samples_interleaved(), 0);
        if matches!(audio, GenericAudioBufferRef::F32(_) | GenericAudioBufferRef::F64(_)) {
            // Rounded like FFmpeg does; Symphonia's own conversion
            // truncates.
            floats.resize(samples.len(), 0.0);
            audio.copy_to_slice_interleaved(&mut floats);
            for (sample, float) in samples.iter_mut().zip(&floats) {
                *sample = (float * 32768.0).round_ties_even().clamp(-32768.0, 32767.0) as i16;
            }
        } else {
            audio.copy_to_slice_interleaved(&mut samples);
        }
        let n = samples.len().min(remaining);
        fingerprinter.feed(&samples[..n])?;
        remaining -= n;
        if remaining == 0 {
            break;
        }
    }
    let Some((rate, channels)) = spec else { return Ok(None) };
    // A damaged file is used if enough of it decoded.
    if let Some(err) = damaged {
        let decoded = MAX_SECONDS * rate as usize * channels - remaining;
        if remaining > 0 && decoded < MIN_SECONDS * rate as usize * channels {
            return Err(err).context("cannot decode the audio");
        }
    }
    fingerprinter.finish()?;
    let Some(duration) = duration(path) else {
        bail!("cannot tell the length of the audio");
    };
    Ok(Some(Fingerprint {
        duration,
        fingerprint: fingerprinter.encode(),
    }))
}

/// The duration of a file from its audio properties.
pub fn duration(path: &Path) -> Option<f64> {
    use lofty::file::AudioFile;
    let file = lofty::read_from_path(path).ok()?;
    let duration = file.properties().duration().as_secs_f64();
    (duration > 0.0).then_some(duration)
}

/// Runs `fpcalc` on a file.
pub fn fpcalc(path: &Path) -> Result<Fingerprint> {
    let output = Command::new("fpcalc")
        .arg("-json")
        .arg(path)
        .output()
        .context("cannot run fpcalc (is Chromaprint installed?)")?;
    if !output.status.success() {
        bail!("fpcalc failed: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    serde_json::from_slice(&output.stdout).context("cannot parse fpcalc output")
}

/// For trying the fingerprinting out: compares it with fpcalc's on each
/// file. Only in debug builds.
#[cfg(all(feature = "builtin-fingerprint", debug_assertions))]
pub fn compare(paths: &[std::path::PathBuf]) -> Result<()> {
    use std::time::Instant;
    let (mut ours_time, mut fpcalc_time) = (0.0, 0.0);
    for path in paths {
        let name = path.display();
        let start = Instant::now();
        let ours = builtin(path);
        ours_time += start.elapsed().as_secs_f64();
        let start = Instant::now();
        let theirs = fpcalc(path);
        fpcalc_time += start.elapsed().as_secs_f64();
        let (ours, theirs) = match (ours, theirs) {
            (Ok(Some(ours)), Ok(theirs)) => (ours, theirs),
            (Ok(None), _) => {
                println!("unsupported  {name}");
                continue;
            }
            (Err(err), _) => {
                println!("error        {name}: {err:#}");
                continue;
            }
            (_, Err(err)) => {
                println!("fpcalc error {name}: {err:#}");
                continue;
            }
        };
        if ours.fingerprint == theirs.fingerprint {
            println!("identical    {name}  ({:.1}s vs {:.1}s)", ours.duration, theirs.duration);
            continue;
        }
        let (a, _) = chromaprint::decode_fingerprint(&ours.fingerprint)?;
        let (b, _) = chromaprint::decode_fingerprint(&theirs.fingerprint)?;
        let n = a.len().min(b.len());
        let bits: u32 = a.iter().zip(&b).map(|(x, y)| (x ^ y).count_ones()).sum();
        let similarity = if n == 0 { 0.0 } else { 1.0 - f64::from(bits) / (32.0 * n as f64) };
        let differing = a.iter().zip(&b).filter(|(x, y)| x != y).count();
        println!(
            "{:7.3}% same, {bits} bits in {differing} items differ  {name}  ({} vs {} items, {:.1}s vs {:.1}s)",
            100.0 * similarity,
            a.len(),
            b.len(),
            ours.duration,
            theirs.duration
        );
    }
    println!("time: {ours_time:.2}s built in, {fpcalc_time:.2}s fpcalc");
    Ok(())
}

#[cfg(all(test, feature = "builtin-fingerprint"))]
mod tests {
    use super::*;

    /// A 16-bit stereo WAV file with the given samples.
    fn wav(samples: &[i16], rate: u32) -> Vec<u8> {
        let data = (samples.len() * 2) as u32;
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + data).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes()); // PCM
        out.extend(2u16.to_le_bytes()); // channels
        out.extend(rate.to_le_bytes());
        out.extend((rate * 4).to_le_bytes());
        out.extend(4u16.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend(data.to_le_bytes());
        for s in samples {
            out.extend(s.to_le_bytes());
        }
        out
    }

    #[test]
    fn fingerprints_the_first_two_minutes() {
        // 130 s of noise-like audio, from a simple generator.
        let rate = 11025;
        let mut state: u32 = 1;
        let samples: Vec<i16> = (0..130 * rate * 2)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (state >> 16) as i16 / 4
            })
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("noise.wav");
        std::fs::write(&path, wav(&samples, rate as u32)).unwrap();

        let ours = builtin(&path).unwrap().unwrap();
        let mut expected = Fingerprinter::new(Algorithm::default());
        expected.start(rate as u32, 2).unwrap();
        expected.feed(&samples[..120 * rate * 2]).unwrap();
        expected.finish().unwrap();
        assert_eq!(ours.fingerprint, expected.encode());
        assert!((ours.duration - 130.0).abs() < 0.01);
    }

    #[test]
    fn unknown_formats_are_left_to_fpcalc() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not-audio.m4a");
        std::fs::write(&path, b"\0\0\0\x20ftypM4A \0\0\0\0M4A mp42isom\0\0\0\0").unwrap();
        assert!(builtin(&path).unwrap().is_none());
    }
}
