mod config;
mod edit;
mod formats;
mod import;
mod metadata;
mod naming;
mod script;
mod tags;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "Album-oriented music tagger")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Match an album against MusicBrainz and tag it
    Import {
        /// Audio files or directories (searched recursively), all one album
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Use this MusicBrainz release (URL or MBID) instead of searching
        #[arg(long)]
        release: Option<String>,
        /// What saving does with the files, instead of files.mode in the
        /// configuration
        #[arg(long, value_name = "MODE", conflicts_with_all = ["copy", "move_files"])]
        files: Option<config::FileMode>,
        /// Copy the files into the library (same as --files copy)
        #[arg(long, conflicts_with = "move_files")]
        copy: bool,
        /// Move the files into the library (same as --files move)
        #[arg(long = "move", id = "move_files")]
        move_files: bool,
        /// The library folder, instead of files.library in the configuration
        #[arg(long, value_name = "DIR")]
        library: Option<PathBuf>,
        /// Don't fingerprint the files or look them up on AcoustID; the
        /// release is the one in the files' MusicBrainz tags, the one given
        /// with --release, or chosen once tuvok starts. Files are matched
        /// to tracks by their tags and lengths.
        #[arg(long)]
        no_scan: bool,
    },
    /// Compare tuvok's fingerprints with fpcalc's (debug builds only)
    #[cfg(all(feature = "builtin-fingerprint", debug_assertions))]
    #[command(hide = true)]
    CompareFingerprints {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Edit tags by hand
    Edit {
        /// Audio files or directories (searched recursively)
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
}

const AUDIO_EXTENSIONS: &[&str] = &["flac", "ogg", "oga", "opus", "mp3", "m4a", "mp4"];

fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| AUDIO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn collect_files(path: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let metadata = fs::metadata(path).with_context(|| format!("cannot access {}", path.display()))?;
    if metadata.is_dir() {
        let mut entries = fs::read_dir(path)
            .with_context(|| format!("cannot read directory {}", path.display()))?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        entries.sort();
        for entry in entries {
            collect_files(&entry, files)?;
        }
    } else if is_audio_file(path) {
        files.push(path.to_path_buf());
    }
    Ok(())
}

fn collect_all(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for path in paths {
        collect_files(path, &mut files)?;
    }
    if files.is_empty() {
        bail!("no audio files found");
    }
    Ok(files)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut config = config::load()?;
    match cli.command {
        Command::Import {
            paths,
            release,
            files,
            copy,
            move_files,
            library,
            no_scan,
        } => {
            let mode = files
                .or(copy.then_some(config::FileMode::Copy))
                .or(move_files.then_some(config::FileMode::Move));
            config.files.override_with(mode, library)?;
            let files = collect_all(&paths)?;
            import::run(&config, &files, release.as_deref(), !no_scan)?;
        }
        #[cfg(all(feature = "builtin-fingerprint", debug_assertions))]
        Command::CompareFingerprints { paths } => {
            import::fingerprint::compare(&collect_all(&paths)?)?;
        }
        Command::Edit { paths } => {
            let files = collect_all(&paths)?;
            let (entries, errors) = edit::load_files(&files);
            if entries.is_empty() {
                for error in &errors {
                    eprintln!("{error}");
                }
                bail!("no files could be loaded");
            }
            let result = edit::run(entries, errors.len());
            for error in &errors {
                eprintln!("skipped {error}");
            }
            result?;
        }
    }
    Ok(())
}

/// A length as "6:41".
pub fn format_length(seconds: f64) -> String {
    let s = seconds.round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}
