//! `rl-core-cli cache helpers`:
//! stdin (UTF-8 JSON) to single-line JSON, matching `parity-harness/.../Main.kt`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct CacheIn {
    #[serde(default)]
    url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CacheOut {
    high_res: String,
}

/// Answers `cache helpers`; others go to Kotlin.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 || args[0] != "helpers" {
        return None;
    }

    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }
    let raw = String::from_utf8_lossy(&input);
    let Ok(req) = serde_json::from_str::<CacheIn>(&raw) else {
        return Some(ExitCode::FAILURE);
    };
    let res = CacheOut {
        high_res: rl_cache::range::high_res_artwork_url(&req.url),
    };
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
