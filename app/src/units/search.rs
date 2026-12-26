//! `rl-core-cli search rank`: stdin JSON -> ranked `RankTrack` JSON Lines.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use rl_core::search_ranking::{RankTrack, rank_songs_for_query};
use serde::Deserialize;

#[derive(Deserialize)]
struct SearchIn {
    query: String,
    tracks: Vec<RankTrack>,
}

/// Answers `search rank`; any other arguments go to the original.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 || args[0] != "rank" {
        return None;
    }
    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }
    let Ok(req) = serde_json::from_slice::<SearchIn>(&input) else {
        return Some(ExitCode::FAILURE);
    };
    let mut out = String::new();
    for track in rank_songs_for_query(&req.query, req.tracks) {
        match serde_json::to_string(&track) {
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
