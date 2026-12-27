//! `rl-core-cli update version`:
//! stdin (UTF-8 JSON) to single-line JSON, matching `parity-harness/.../Main.kt`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionIn {
    #[serde(default)]
    a: String,
    #[serde(default)]
    b: String,
    #[serde(default)]
    file_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VersionOut {
    cmp: i32,
    android_cmp: i32,
    parts: Vec<i32>,
    file_version: Option<String>,
}

/// Answers `update version`; others go to Kotlin.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 || args[0] != "version" {
        return None;
    }

    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }
    let raw = String::from_utf8_lossy(&input);
    let Ok(req) = serde_json::from_str::<VersionIn>(&raw) else {
        return Some(ExitCode::FAILURE);
    };

    let res = VersionOut {
        cmp: rl_update::compare_versions(&req.a, &req.b),
        android_cmp: rl_update::compare_android_versions(&req.a, &req.b),
        parts: rl_update::parse_version(&req.a),
        file_version: rl_update::version_of_file(&req.file_name),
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
