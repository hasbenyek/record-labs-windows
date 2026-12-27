//! `rl-core-cli color vibrant`: stdin JSON `{"pixels":[...]}` -> `{"argb":...}`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct ColorIn {
    pixels: Vec<i32>,
}

#[derive(Serialize)]
struct ColorOut {
    argb: i32,
}

/// Answers `color vibrant`; any other arguments go to the original.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 || args[0] != "vibrant" {
        return None;
    }
    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }
    let Ok(req) = serde_json::from_slice::<ColorIn>(&input) else {
        return Some(ExitCode::FAILURE);
    };
    let pixels_u32: Vec<u32> = req.pixels.into_iter().map(|p| p as u32).collect();
    let argb = rl_core::color::extract_vibrant_argb(&pixels_u32) as i32;
    let Ok(mut out) = serde_json::to_string(&ColorOut { argb }) else {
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
