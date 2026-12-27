//! `rl-core-cli effects volume`: stdin JSON -> `{"volumeMicro":...,"fadingIn":...}`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VolumeIn {
    #[serde(default = "default_one")]
    user_volume: f32,
    #[serde(default)]
    normalize_volume: bool,
    #[serde(default)]
    loudness_db: Option<f64>,
    #[serde(default)]
    crossfade_seconds: i32,
    #[serde(default)]
    fading_in: bool,
    #[serde(default)]
    position_ms: i64,
    #[serde(default)]
    duration_ms: i64,
}

fn default_one() -> f32 {
    1.0
}

/// Answers `effects volume`; any other arguments go to the original.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 || args[0] != "volume" {
        return None;
    }
    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }
    let Ok(req) = serde_json::from_slice::<VolumeIn>(&input) else {
        return Some(ExitCode::FAILURE);
    };
    let res = rl_core::playback_effects::compute_effects_volume(
        req.user_volume,
        req.normalize_volume,
        req.loudness_db,
        req.crossfade_seconds,
        req.fading_in,
        req.position_ms,
        req.duration_ms,
    );
    let Ok(mut out) = serde_json::to_string(&res) else {
        return Some(ExitCode::FAILURE);
    };
    out.push('\n');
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
