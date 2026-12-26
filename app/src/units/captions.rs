//! `rl-core-cli captions parse`: stdin (UTF-8) -> JSON Lines of `MusicVideoCaptionCue`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;

/// Answers `captions parse`; any other arguments go to the original.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 || args[0] != "parse" {
        return None;
    }
    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }
    let raw = String::from_utf8_lossy(&input);
    let mut out = String::new();
    for cue in rl_media::captions::parse_caption_cues(&raw) {
        match serde_json::to_string(&cue) {
            Ok(json) => out.push_str(&json),
            Err(_) => return Some(ExitCode::FAILURE),
        }
        out.push('\n');
    }
    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(out.as_bytes())
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return Some(ExitCode::FAILURE);
    }
    Some(ExitCode::SUCCESS)
}
