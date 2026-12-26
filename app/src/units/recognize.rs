//! `rl-core-cli recognize signature`: stdin JSON -> `SongSignature` JSON line or `null`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SigIn {
    samples: Vec<i16>,
    #[serde(default)]
    start_sample: usize,
    #[serde(default = "default_max_seconds")]
    max_seconds: f64,
}

fn default_max_seconds() -> f64 {
    12.0
}

/// Answers `recognize signature`; any other arguments go to the original.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 || args[0] != "signature" {
        return None;
    }
    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }
    let Ok(req) = serde_json::from_slice::<SigIn>(&input) else {
        return Some(ExitCode::FAILURE);
    };
    let sig = rl_recognize::generate(&req.samples, req.start_sample, req.max_seconds);
    let Ok(mut out) = serde_json::to_string(&sig) else {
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
